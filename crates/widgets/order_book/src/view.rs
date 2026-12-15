use std::{cell::RefCell, rc::Rc};

use data_core::{Decimal, format_decimal_places};
use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::Window,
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
    style::{Cursor, GradientKind, GradientStyle, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextSpan, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    book::{
        BookSide, GroupedBookSnapshot, GroupedLevel, ListingDisplayMeta, QuantityUnitLabel,
        TickDirection, format_ratio_percent,
    },
    config::{OrderBookDisplayMode, OrderBookTabConfig},
    depth::DepthLadder,
    flash::{
        DEPTH_BAR_FLASH_PEAK_OPACITY, DEPTH_BAR_REST_OPACITY, DEPTH_FLASH_DURATION_S,
        DepthFlashTracker, SlotFlashAction,
    },
    grouping::{StepLadder, format_step_text},
};

pub const TOP_TOOLBAR_HEIGHT_PX: f32 = 32.0;
pub const HEADER_HEIGHT_PX: f32 = 24.0;
pub const MID_BAR_HEIGHT_PX: f32 = 32.0;
pub const IMBALANCE_BAR_HEIGHT_PX: f32 = 28.0;
const FIXED_BODY_CHROME_PX: f32 = TOP_TOOLBAR_HEIGHT_PX
    + 1.0
    + HEADER_HEIGHT_PX
    + 1.0
    + 1.0
    + MID_BAR_HEIGHT_PX
    + 1.0
    + 1.0
    + IMBALANCE_BAR_HEIGHT_PX;
const BANNER_ALLOWANCE_PX: f32 = 44.0;
const IMBALANCE_BAR_HEIGHT_INNER_PX: f32 = 6.0;
const IMBALANCE_GAP_PX: f32 = 1.5;
const IMBALANCE_LABEL_WIDTH_PX: f32 = 44.0;
const MODE_BUTTON_SIZE_PX: f32 = 24.0;
const HOVER_CARD_WIDTH_PX: f32 = 224.0;
const DEPTH_SPRING_STIFFNESS: f64 = 340.0;
const IMBALANCE_SPRING_STIFFNESS: f64 = 300.0;
const HOVER_RANGE_OPACITY: f32 = 0.018;
const HOVER_EDGE_ROW_OPACITY: f32 = 0.022;
const HOVER_EDGE_LINE_OPACITY: f32 = 0.38;

fn pixel_spring(stiffness: f64) -> TransitionCurve {
    let mut cfg = SpringConfig::critical(stiffness, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    TransitionCurve::Spring(cfg)
}

#[derive(Clone, Copy, Debug)]
pub enum ViewAction {
    SelectDisplayMode(OrderBookDisplayMode),
    SelectPriceStep(Decimal),
    SelectWindowSize(usize),
    Scroll(BookSide, f32),
    HoverMove(BookSide, LogicalPoint),
    HoverLeave(BookSide),
}

#[derive(Clone, Copy)]
pub struct ToolbarSyncParams<'a> {
    pub config: &'a OrderBookTabConfig,
    pub ladder: StepLadder,
    pub active_step: Option<Decimal>,
    pub depth_ladder: DepthLadder,
    pub active_window: usize,
    pub disabled: bool,
    pub force: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverTarget {
    pub side: BookSide,
    pub rank: usize,
    pub visible_slot: usize,
}

#[derive(Clone, Copy, Debug)]
struct ModeButtonDom {
    mode: OrderBookDisplayMode,
    root: NodeId,
    left_bars: [NodeId; 4],
    right_bars: [NodeId; 4],
}

#[derive(Clone, Copy, Debug)]
struct HoverOverlayDom {
    range_veil: NodeId,
    edge_row: NodeId,
    edge_line: NodeId,
    range_visible: bool,
    edge_visible: bool,
}

struct RowSlotDom {
    bar_node: NodeId,
    row_node: NodeId,
    price_node: NodeId,
    amount_node: NodeId,
    total_node: NodeId,
    active: bool,
    bound_price: Option<Decimal>,
    last_amount: Option<Decimal>,
    last_total: Option<Decimal>,
    last_step_places: u32,
    last_qty_places: u32,
    width_initialized: bool,
    target_x: f32,
    target_w: f32,
    last_y: f32,
    last_h: f32,
}

struct SidePool {
    side: BookSide,
    slot: NodeId,
    bars_layer: NodeId,
    hover: HoverOverlayDom,
    rows_layer: NodeId,
    rows: Vec<RowSlotDom>,
    visible_count: usize,
    last_rect: LogicalRect,
    last_logical_row_h: f32,
    last_eff_row_h: f32,
    shown: bool,
    prev_prices_scratch: Vec<Option<Decimal>>,
    flash_scratch: Vec<SlotFlashAction>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ToolbarSignature {
    disabled: bool,
    ladder: StepLadder,
    active_step: Option<Decimal>,
    depth_ladder: DepthLadder,
    active_window: usize,
    locale: i18n::Locale,
}

pub struct OrderBookView {
    body_root: NodeId,
    top_toolbar: NodeId,
    top_right: NodeId,
    toolbar_divider: NodeId,
    header_price: NodeId,
    header_amount: NodeId,
    header_total: NodeId,
    divider_top: NodeId,
    asks: SidePool,
    mid_divider_top: NodeId,
    mid_bar: NodeId,
    mid_divider_bottom: NodeId,
    mid_price_node: NodeId,
    mid_arrow_node: NodeId,
    spread_node: NodeId,
    bids: SidePool,
    divider_bottom: NodeId,
    imbalance_bar: NodeId,
    bid_pct_node: NodeId,
    imbalance_track: NodeId,
    imbalance_bid_bar: NodeId,
    imbalance_ask_bar: NodeId,
    ask_pct_node: NodeId,
    mode_buttons: [ModeButtonDom; 3],
    active_mode: OrderBookDisplayMode,
    last_mid_text: SmolStr,
    last_mid_dir: TickDirection,
    last_spread_text: SmolStr,
    last_bid_pct_text: SmolStr,
    last_ask_pct_text: SmolStr,
    last_header_texts: (SmolStr, SmolStr, SmolStr),
    last_imbalance_rect: LogicalRect,
    imbalance_initialized: bool,
    imbalance_bid_w: f32,
    imbalance_ask_x: f32,
    imbalance_ask_w: f32,
    last_toolbar_sig: Option<ToolbarSignature>,
    toolbar_rebuilds: u64,
    actions: Rc<RefCell<Vec<ViewAction>>>,
}

impl OrderBookView {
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
            accesskit::Role::Table,
            lang.text("widget.order_book.book"),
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
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
        );

        let top_left = ui.mount_box(
            top_toolbar,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(0.0)
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        ui.set_a11y(
            top_left,
            accesskit::Role::RadioGroup,
            lang.text("widget.order_book.mode_both"),
            None,
        );

        let mode_buttons = [
            mount_mode_button(
                ui,
                top_left,
                OrderBookDisplayMode::Both,
                true,
                lang,
                Rc::clone(&actions),
            ),
            mount_mode_button(
                ui,
                top_left,
                OrderBookDisplayMode::BidsOnly,
                false,
                lang,
                Rc::clone(&actions),
            ),
            mount_mode_button(
                ui,
                top_left,
                OrderBookDisplayMode::AsksOnly,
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

        let toolbar_divider = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let header_row = ui.mount_box(body_root, header_row_layout(), VisualStyle::default());
        let muted = ui.theme.palette.text_muted;
        let header_price = ui.mount_text_styled(
            header_row,
            lang.text("common.price"),
            header_text_style(&ui.theme, muted, TextAlign::Start),
            price_col_layout(),
        );
        ui.set_a11y(
            header_price,
            accesskit::Role::ColumnHeader,
            lang.text("common.price"),
            None,
        );
        let header_amount = ui.mount_text_styled(
            header_row,
            lang.text("common.amount"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            amount_col_layout(),
        );
        ui.set_a11y(
            header_amount,
            accesskit::Role::ColumnHeader,
            lang.text("common.amount"),
            None,
        );
        let header_total = ui.mount_text_styled(
            header_row,
            SmolStr::new_static("Total"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            total_col_layout(),
        );
        ui.set_a11y(
            header_total,
            accesskit::Role::ColumnHeader,
            SmolStr::new_static("Total"),
            None,
        );

        let divider_top = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let asks = mount_side_pool(ui, body_root, BookSide::Ask, Rc::clone(&actions));

        let mid_divider_top = ui.mount_box(
            body_root,
            divider_layout(true),
            VisualStyle::default().with_background(divider_color),
        );

        let mid_bar = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(MID_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(10.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            mid_bar,
            accesskit::Role::Status,
            SmolStr::new_static("Mid price"),
            Some(SmolStr::new_static("--")),
        );

        let mid_left = ui.mount_box(
            mid_bar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let mid_price_node = ui.mount_text_styled(
            mid_left,
            SmolStr::new_static("--"),
            mid_price_style(&ui.theme, ui.theme.palette.text_primary),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let mid_arrow_node = Icon::new(IconName::Minus)
            .size(IconSize::Xs.px())
            .color(ui.theme.palette.text_muted)
            .mount(ui, mid_left);
        let spread_node = ui.mount_text_styled(
            mid_bar,
            SmolStr::new_static(""),
            spread_style(&ui.theme),
            LayoutStyle::default().flex_shrink(0.0),
        );

        let mid_divider_bottom = ui.mount_box(
            body_root,
            divider_layout(true),
            VisualStyle::default().with_background(divider_color),
        );

        let bids = mount_side_pool(ui, body_root, BookSide::Bid, Rc::clone(&actions));

        let divider_bottom = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let imbalance_bar = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(IMBALANCE_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            imbalance_bar,
            accesskit::Role::Meter,
            SmolStr::new_static("Order book imbalance"),
            Some(SmolStr::new_static("50.0% / 50.0%")),
        );

        let bid_pct_node = ui.mount_text_styled(
            imbalance_bar,
            SmolStr::new_static("50.0%"),
            imbalance_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            LayoutStyle::default()
                .width(px(IMBALANCE_LABEL_WIDTH_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );

        let imbalance_track = ui.mount_box(
            imbalance_bar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(24.0))
                .height(px(IMBALANCE_BAR_HEIGHT_INNER_PX))
                .relative()
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(ui.theme.palette.divider)
                .with_radius(ui.theme.radius.xs),
        );
        ui.window.set_pointer_transparent(imbalance_track, true);
        let imbalance_bid_bar =
            mount_imbalance_segment(ui, imbalance_track, ui.theme.market_color(true));
        let imbalance_ask_bar =
            mount_imbalance_segment(ui, imbalance_track, ui.theme.market_color(false));

        let ask_pct_node = ui.mount_text_styled(
            imbalance_bar,
            SmolStr::new_static("50.0%"),
            imbalance_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::End),
            LayoutStyle::default()
                .width(px(IMBALANCE_LABEL_WIDTH_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );

        Self {
            body_root,
            top_toolbar,
            top_right,
            toolbar_divider,
            header_price,
            header_amount,
            header_total,
            divider_top,
            asks,
            mid_divider_top,
            mid_bar,
            mid_divider_bottom,
            mid_price_node,
            mid_arrow_node,
            spread_node,
            bids,
            divider_bottom,
            imbalance_bar,
            bid_pct_node,
            imbalance_track,
            imbalance_bid_bar,
            imbalance_ask_bar,
            ask_pct_node,
            mode_buttons,
            active_mode: OrderBookDisplayMode::Both,
            last_mid_text: SmolStr::new_static("--"),
            last_mid_dir: TickDirection::Flat,
            last_spread_text: SmolStr::new_static(""),
            last_bid_pct_text: SmolStr::new_static("50.0%"),
            last_ask_pct_text: SmolStr::new_static("50.0%"),
            last_header_texts: (
                lang.text("common.price"),
                lang.text("common.amount"),
                SmolStr::new_static("Total"),
            ),
            last_imbalance_rect: LogicalRect::ZERO,
            imbalance_initialized: false,
            imbalance_bid_w: 0.0,
            imbalance_ask_x: 0.0,
            imbalance_ask_w: 0.0,
            last_toolbar_sig: None,
            toolbar_rebuilds: 0,
            actions,
        }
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

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn top_toolbar(&self) -> NodeId {
        self.top_toolbar
    }

    pub const fn mid_bar(&self) -> NodeId {
        self.mid_bar
    }

    pub const fn imbalance_bid_bar(&self) -> NodeId {
        self.imbalance_bid_bar
    }

    pub const fn imbalance_ask_bar(&self) -> NodeId {
        self.imbalance_ask_bar
    }

    pub fn side_slot(&self, side: BookSide) -> NodeId {
        match side {
            BookSide::Ask => self.asks.slot,
            BookSide::Bid => self.bids.slot,
        }
    }

    pub fn side_bar_node(&self, side: BookSide, slot: usize) -> Option<NodeId> {
        let pool = match side {
            BookSide::Ask => &self.asks,
            BookSide::Bid => &self.bids,
        };
        pool.rows.get(slot).map(|r| r.bar_node)
    }

    pub fn side_row_node(&self, side: BookSide, slot: usize) -> Option<NodeId> {
        let pool = match side {
            BookSide::Ask => &self.asks,
            BookSide::Bid => &self.bids,
        };
        pool.rows.get(slot).map(|r| r.row_node)
    }

    pub fn hover_nodes(&self, side: BookSide) -> (NodeId, NodeId, NodeId) {
        let h = match side {
            BookSide::Ask => self.asks.hover,
            BookSide::Bid => self.bids.hover,
        };
        (h.range_veil, h.edge_row, h.edge_line)
    }

    pub fn set_display_mode(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        mode: OrderBookDisplayMode,
    ) {
        let changed = self.active_mode != mode;
        self.active_mode = mode;
        for btn in self.mode_buttons {
            let active = btn.mode == mode;
            apply_mode_button_style(window, theme, btn, active);
        }
        if !changed {
            return;
        }
        let show_asks = mode.shows_asks();
        let show_bids = mode.shows_bids();
        if self.asks.shown != show_asks {
            self.asks.shown = show_asks;
            let _ = window.set_layout_style(self.asks.slot, side_slot_layout(show_asks));
            let _ = window.set_layout_style(self.mid_divider_top, divider_layout(show_asks));
            if !show_asks {
                hide_hover_overlay(window, &mut self.asks.hover);
            }
        }
        if self.bids.shown != show_bids {
            self.bids.shown = show_bids;
            let _ = window.set_layout_style(self.bids.slot, side_slot_layout(show_bids));
            let _ = window.set_layout_style(self.mid_divider_bottom, divider_layout(show_bids));
            if !show_bids {
                hide_hover_overlay(window, &mut self.bids.hover);
            }
        }
    }

    pub fn sync_toolbar(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        params: ToolbarSyncParams<'_>,
    ) {
        self.set_display_mode(ui.window, &ui.theme, params.config.display_mode);
        let active_step = params.active_step.map(|s| s.normalize());
        let sig = ToolbarSignature {
            disabled: params.disabled,
            ladder: params.ladder,
            active_step,
            depth_ladder: params.depth_ladder,
            active_window: params.active_window,
            locale: lang.current(),
        };
        if !params.force && self.last_toolbar_sig == Some(sig) {
            return;
        }
        self.last_toolbar_sig = Some(sig);
        self.toolbar_rebuilds = self.toolbar_rebuilds.wrapping_add(1);
        ui.clear_children(self.top_right);

        let ladder = params.ladder;
        let price_options: Vec<SelectOption> = if ladder.is_empty() {
            vec![SelectOption::new("--", "--")]
        } else {
            ladder
                .as_slice()
                .iter()
                .map(|&step| {
                    let label = format_step_text(step);
                    SelectOption::new(label.clone(), label)
                })
                .collect()
        };
        let price_selected = if ladder.is_empty() {
            Some(0)
        } else {
            active_step
                .and_then(|step| ladder.position(step))
                .or(Some(0))
        };
        let price_current_label = price_selected
            .and_then(|idx| price_options.get(idx))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| SmolStr::new_static("--"));

        let q_price = Rc::clone(&self.actions);
        let price_trigger = Select::new(price_options, price_selected)
            .size(ControlSize::Xs)
            .tone(SelectTone::Default)
            .fit_content(true)
            .popup_min_width(px(84.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::End)
            .disabled(params.disabled || ladder.is_empty())
            .mount_with(ui, self.top_right, move |idx| {
                if let Some(step) = ladder.get(idx) {
                    q_price.borrow_mut().push(ViewAction::SelectPriceStep(step));
                }
            });
        ui.set_a11y(
            price_trigger.root(),
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {price_current_label}",
                lang.text("widget.order_book.price_grouping")
            ),
            Some(price_current_label),
        );

        let depth_ladder = params.depth_ladder;
        let window_options: Vec<SelectOption> = if depth_ladder.is_empty() {
            vec![SelectOption::new("--", "--")]
        } else {
            depth_ladder
                .iter()
                .map(|count| {
                    let label = t!(lang.translate(), "widget.order_book.rows", count = count);
                    SelectOption::new(format_smolstr!("{count}"), label)
                })
                .collect()
        };
        let window_selected = if depth_ladder.is_empty() {
            Some(0)
        } else {
            depth_ladder.position(params.active_window).or(Some(0))
        };
        let window_current_label = window_selected
            .and_then(|idx| window_options.get(idx))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| SmolStr::new_static("--"));

        let q_window = Rc::clone(&self.actions);
        let window_trigger = Select::new(window_options, window_selected)
            .size(ControlSize::Xs)
            .tone(SelectTone::Default)
            .fit_content(true)
            .popup_min_width(px(88.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::End)
            .disabled(params.disabled || depth_ladder.is_empty())
            .mount_with(ui, self.top_right, move |idx| {
                if let Some(count) = depth_ladder.get(idx) {
                    q_window
                        .borrow_mut()
                        .push(ViewAction::SelectWindowSize(count));
                }
            });
        ui.set_a11y(
            window_trigger.root(),
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {window_current_label}",
                lang.text("widget.order_book.visible_rows")
            ),
            Some(window_current_label),
        );
    }

    pub fn sync_header(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        meta: Option<&ListingDisplayMeta>,
        force_style: bool,
    ) {
        let tr = lang.translate();
        let (price_label, amount_label, total_label) = match meta {
            Some(m) => {
                let unit_text = match &m.amount_unit {
                    QuantityUnitLabel::Asset(code) => code.clone(),
                    QuantityUnitLabel::Contracts => lang.text("widget.order_book.contracts_unit"),
                    QuantityUnitLabel::OutcomeTokens => {
                        lang.text("widget.order_book.outcome_tokens_unit")
                    }
                };
                (
                    t!(
                        tr,
                        "widget.order_book.price_with_unit",
                        unit = m.quote_label
                    ),
                    t!(tr, "widget.order_book.amount_with_unit", unit = unit_text),
                    t!(tr, "widget.order_book.total_with_unit", unit = unit_text),
                )
            }
            None => (
                lang.text("common.price"),
                lang.text("common.amount"),
                SmolStr::new_static("Total"),
            ),
        };
        let muted = theme.palette.text_muted;
        if force_style || self.last_header_texts.0 != price_label {
            self.last_header_texts.0 = price_label.clone();
            window.set_text_content_paint_only(
                self.header_price,
                TextContent::styled(
                    price_label.clone(),
                    header_text_style(theme, muted, TextAlign::Start),
                ),
            );
            window.set_a11y(
                self.header_price,
                accesskit::Role::ColumnHeader,
                price_label,
                None,
            );
        }
        if force_style || self.last_header_texts.1 != amount_label {
            self.last_header_texts.1 = amount_label.clone();
            window.set_text_content_paint_only(
                self.header_amount,
                TextContent::styled(
                    amount_label.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
            window.set_a11y(
                self.header_amount,
                accesskit::Role::ColumnHeader,
                amount_label,
                None,
            );
        }
        if force_style || self.last_header_texts.2 != total_label {
            self.last_header_texts.2 = total_label.clone();
            window.set_text_content_paint_only(
                self.header_total,
                TextContent::styled(
                    total_label.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
            window.set_a11y(
                self.header_total,
                accesskit::Role::ColumnHeader,
                total_label,
                None,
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
            accesskit::Role::Table,
            lang.text("widget.order_book.book"),
            None,
        );
        ui.set_visual_style(self.top_toolbar, theme.surface_visual(SurfaceRole::FlatRow));
        ui.set_visual_style(
            self.toolbar_divider,
            VisualStyle::default().with_background(divider_color),
        );
        ui.set_visual_style(
            self.divider_top,
            VisualStyle::default().with_background(divider_color),
        );
        ui.set_visual_style(
            self.mid_divider_top,
            VisualStyle::default().with_background(divider_color),
        );
        ui.set_visual_style(
            self.mid_divider_bottom,
            VisualStyle::default().with_background(divider_color),
        );
        ui.set_visual_style(
            self.divider_bottom,
            VisualStyle::default().with_background(divider_color),
        );
        ui.set_visual_style(self.mid_bar, VisualStyle::default());
        ui.set_visual_style(
            self.imbalance_track,
            VisualStyle::default()
                .with_background(divider_color)
                .with_radius(theme.radius.xs),
        );
        ui.set_visual_style(
            self.imbalance_bid_bar,
            VisualStyle::default()
                .with_background(theme.market_color(true))
                .with_radius(theme.radius.xs),
        );
        ui.set_visual_style(
            self.imbalance_ask_bar,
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
        let row_h = logical_row_height(&theme);
        restyle_side_pool(ui.window, &theme, &mut self.asks, row_h);
        restyle_side_pool(ui.window, &theme, &mut self.bids, row_h);
        self.sync_header(ui.window, &theme, lang, meta, true);
        ui.window.set_text_content_paint_only(
            self.bid_pct_node,
            TextContent::styled(
                self.last_bid_pct_text.clone(),
                imbalance_text_style(&theme, theme.market_color(true), TextAlign::Start),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.ask_pct_node,
            TextContent::styled(
                self.last_ask_pct_text.clone(),
                imbalance_text_style(&theme, theme.market_color(false), TextAlign::End),
            ),
        );
    }

    pub fn compute_side_capacities(
        &self,
        window: &Window,
        theme: &Theme,
        window_size: usize,
        has_banner: bool,
    ) -> (usize, usize) {
        let logical_h = logical_row_height(theme);
        let dpr = window.scale().value().max(1.0);
        let row_phys_h = scale_logical_length(logical_h, dpr).max(1.0);
        let eff_row_h = row_phys_h / dpr;
        let asks_h = if self.active_mode.shows_asks() {
            window.node_screen_rect(self.asks.slot).size.height.value()
        } else {
            0.0
        };
        let bids_h = if self.active_mode.shows_bids() {
            window.node_screen_rect(self.bids.slot).size.height.value()
        } else {
            0.0
        };
        let has_measured = (self.active_mode.shows_asks() && asks_h > 1.0)
            || (self.active_mode.shows_bids() && bids_h > 1.0);
        if has_measured {
            let ac = if self.active_mode.shows_asks() {
                let asks_phys_h = (asks_h * dpr).round();
                ((asks_phys_h / row_phys_h).floor() as usize).min(window_size)
            } else {
                0
            };
            let bc = if self.active_mode.shows_bids() {
                let bids_phys_h = (bids_h * dpr).round();
                ((bids_phys_h / row_phys_h).floor() as usize).min(window_size)
            } else {
                0
            };
            return (ac, bc);
        }

        let viewport = window.viewport();
        let banner_pad = if has_banner { BANNER_ALLOWANCE_PX } else { 0.0 };
        let pane_header = theme.chrome.pane_header.value() + 1.0;
        let est_body =
            (viewport.height.value() - pane_header - FIXED_BODY_CHROME_PX - banner_pad).max(0.0);
        match self.active_mode {
            OrderBookDisplayMode::Both => {
                let side_h = (est_body * 0.5).floor();
                let cap = ((side_h / eff_row_h).floor() as usize).min(window_size);
                (cap, cap)
            }
            OrderBookDisplayMode::AsksOnly => {
                let cap = ((est_body / eff_row_h).floor() as usize).min(window_size);
                (cap, 0)
            }
            OrderBookDisplayMode::BidsOnly => {
                let cap = ((est_body / eff_row_h).floor() as usize).min(window_size);
                (0, cap)
            }
        }
    }

    pub fn geometry_changed(&self, window: &Window, theme: &Theme) -> bool {
        let logical_h = logical_row_height(theme);
        let eff_row_h = effective_row_height(window, theme);
        let inset = row_inset_logical(window);
        let asks_rect = window.node_screen_rect(self.asks.slot);
        let bids_rect = window.node_screen_rect(self.bids.slot);
        let imb_rect = window.node_screen_rect(self.imbalance_track);
        (self.active_mode.shows_asks() && !rects_close(asks_rect, self.asks.last_rect))
            || (self.active_mode.shows_bids() && !rects_close(bids_rect, self.bids.last_rect))
            || !rects_close(imb_rect, self.last_imbalance_rect)
            || (logical_h - self.asks.last_logical_row_h).abs() > 0.05
            || (logical_h - self.bids.last_logical_row_h).abs() > 0.05
            || (eff_row_h - self.asks.last_eff_row_h).abs() > 0.01
            || (eff_row_h - self.bids.last_eff_row_h).abs() > 0.01
            || side_bar_alignment_stale(window, &self.asks, inset)
            || side_bar_alignment_stale(window, &self.bids, inset)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync_book(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        snapshot: &GroupedBookSnapshot,
        meta: Option<&ListingDisplayMeta>,
        flash: &mut DepthFlashTracker,
        asks_scroll: usize,
        bids_scroll: usize,
        asks_cap: usize,
        bids_cap: usize,
        allow_flash: bool,
        snap_widths: bool,
        force_styles: bool,
    ) {
        let theme = ui.theme.clone();
        let now_s = ui.window.clock_s();
        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();

        self.sync_header(ui.window, &theme, lang, meta, force_styles);

        let asks_end = (asks_scroll + asks_cap).min(snapshot.asks.len());
        let visible_asks = if self.active_mode.shows_asks() && asks_scroll < asks_end {
            &snapshot.asks[asks_scroll..asks_end]
        } else {
            &[]
        };
        sync_side_pool(
            ui,
            &theme,
            &mut self.asks,
            &snapshot.asks,
            visible_asks,
            asks_cap,
            snapshot.step_places,
            snapshot.qty_places,
            now_s,
            allow_flash,
            snap_widths,
            reduce_motion,
            force_styles,
            flash,
        );

        self.sync_mid_bar(ui.window, &theme, lang, snapshot, force_styles);

        let bids_end = (bids_scroll + bids_cap).min(snapshot.bids.len());
        let visible_bids = if self.active_mode.shows_bids() && bids_scroll < bids_end {
            &snapshot.bids[bids_scroll..bids_end]
        } else {
            &[]
        };
        sync_side_pool(
            ui,
            &theme,
            &mut self.bids,
            &snapshot.bids,
            visible_bids,
            bids_cap,
            snapshot.step_places,
            snapshot.qty_places,
            now_s,
            allow_flash,
            snap_widths,
            reduce_motion,
            force_styles,
            flash,
        );

        self.sync_imbalance_bar(
            ui.window,
            &theme,
            snapshot.bid_ratio,
            snapshot.ask_ratio,
            snap_widths || reduce_motion,
        );
    }

    pub fn clear_content(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        clear_side_pool(window, &mut self.asks);
        clear_side_pool(window, &mut self.bids);
        let empty = GroupedBookSnapshot::default();
        self.sync_mid_bar(window, theme, lang, &empty, false);
        self.sync_imbalance_bar(window, theme, 0.5, 0.5, true);
    }

    pub fn hit_test_hover(
        &self,
        window: &Window,
        theme: &Theme,
        side: BookSide,
        position: LogicalPoint,
        scroll_offset: usize,
        level_count: usize,
    ) -> Option<(HoverTarget, LogicalRect)> {
        let pool = match side {
            BookSide::Ask => &self.asks,
            BookSide::Bid => &self.bids,
        };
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
        let slot_f = match side {
            BookSide::Ask => {
                ((rect.origin.y.value() + rect.size.height.value()) - px_y) / eff_row_h
            }
            BookSide::Bid => (px_y - rect.origin.y.value()) / eff_row_h,
        };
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
                match side {
                    BookSide::Ask => {
                        if px_y < top && visible_slot + 1 < pool.visible_count {
                            visible_slot += 1;
                        } else if px_y >= bot && visible_slot > 0 {
                            visible_slot -= 1;
                        }
                    }
                    BookSide::Bid => {
                        if px_y >= bot && visible_slot + 1 < pool.visible_count {
                            visible_slot += 1;
                        } else if px_y < top && visible_slot > 0 {
                            visible_slot -= 1;
                        }
                    }
                }
            }
        }
        let rank = scroll_offset + visible_slot;
        if rank >= level_count {
            return None;
        }
        let (y, h) = row_node_vertical_span(
            window,
            pool.rows.get(visible_slot).map(|s| s.row_node),
            side,
            rect,
            eff_row_h,
            visible_slot,
        );
        let row_rect = LogicalRect::new(rect.origin.x, px(y), rect.size.width, px(h));
        Some((
            HoverTarget {
                side,
                rank,
                visible_slot,
            },
            row_rect,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync_hover_overlays(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        target: Option<HoverTarget>,
        snapshot: &GroupedBookSnapshot,
        asks_scroll: usize,
        bids_scroll: usize,
    ) {
        let eff_row_h = effective_row_height(window, theme);
        let hairline = row_inset_logical(window);
        sync_side_hover_overlay(
            window,
            &mut self.asks,
            target,
            snapshot.asks.len(),
            asks_scroll,
            eff_row_h,
            hairline,
        );
        sync_side_hover_overlay(
            window,
            &mut self.bids,
            target,
            snapshot.bids.len(),
            bids_scroll,
            eff_row_h,
            hairline,
        );
    }

    fn sync_mid_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        snapshot: &GroupedBookSnapshot,
        force: bool,
    ) {
        let mid_text = snapshot.format_mid_price_text();
        let dir = snapshot.tick_direction;
        let (mid_color, icon_name) = match dir {
            TickDirection::Up => (theme.market_color(true), IconName::ArrowUp),
            TickDirection::Down => (theme.market_color(false), IconName::ArrowDown),
            TickDirection::Flat => (theme.palette.text_primary, IconName::Minus),
        };
        if force || self.last_mid_text != mid_text || self.last_mid_dir != dir {
            let len_changed = self.last_mid_text.len() != mid_text.len();
            self.last_mid_text = mid_text.clone();
            let content = TextContent::styled(mid_text.clone(), mid_price_style(theme, mid_color));
            if len_changed {
                window.set_text_content(self.mid_price_node, content);
            } else {
                window.set_text_content_paint_only(self.mid_price_node, content);
            }
            window.set_a11y(
                self.mid_bar,
                accesskit::Role::Status,
                SmolStr::new_static("Mid price"),
                Some(mid_text),
            );
        }
        if force || self.last_mid_dir != dir {
            self.last_mid_dir = dir;
            let icon_color = match dir {
                TickDirection::Flat => theme.palette.text_muted,
                _ => mid_color,
            };
            Icon::new(icon_name)
                .size(IconSize::Xs.px())
                .color(icon_color)
                .update_node(window, self.mid_arrow_node, icon_color);
        }

        let spread_val = snapshot.format_spread_text();
        let spread_label = t!(
            lang.translate(),
            "widget.order_book.spread",
            value = spread_val
        );
        if force || self.last_spread_text != spread_label {
            let len_changed = self.last_spread_text.len() != spread_label.len();
            self.last_spread_text = spread_label.clone();
            let content = TextContent::styled(spread_label, spread_style(theme));
            if len_changed {
                window.set_text_content(self.spread_node, content);
            } else {
                window.set_text_content_paint_only(self.spread_node, content);
            }
        }
    }

    fn sync_imbalance_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        bid_ratio: f32,
        ask_ratio: f32,
        snap: bool,
    ) {
        let bid_text = format_ratio_percent(bid_ratio);
        let ask_text = format_ratio_percent(ask_ratio);
        let text_changed = self.last_bid_pct_text != bid_text || self.last_ask_pct_text != ask_text;
        if self.last_bid_pct_text != bid_text {
            self.last_bid_pct_text = bid_text.clone();
            window.set_text_content_paint_only(
                self.bid_pct_node,
                TextContent::styled(
                    bid_text.clone(),
                    imbalance_text_style(theme, theme.market_color(true), TextAlign::Start),
                ),
            );
        }
        if self.last_ask_pct_text != ask_text {
            self.last_ask_pct_text = ask_text.clone();
            window.set_text_content_paint_only(
                self.ask_pct_node,
                TextContent::styled(
                    ask_text.clone(),
                    imbalance_text_style(theme, theme.market_color(false), TextAlign::End),
                ),
            );
        }
        if text_changed {
            window.set_a11y(
                self.imbalance_bar,
                accesskit::Role::Meter,
                SmolStr::new_static("Order book imbalance"),
                Some(format_smolstr!("{bid_text} / {ask_text}")),
            );
        }

        let track_rect = window.node_screen_rect(self.imbalance_track);
        let rect_changed = !rects_close(track_rect, self.last_imbalance_rect);
        self.last_imbalance_rect = track_rect;
        let tw = track_rect.size.width.value();
        let th = track_rect.size.height.value();
        if tw <= 1.0 || th <= 1.0 {
            window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::Opacity, 0.0);
            self.imbalance_initialized = false;
            return;
        }

        let r = bid_ratio.clamp(0.0, 1.0);
        let gap = if r > 0.002 && r < 0.998 && tw > 4.0 {
            IMBALANCE_GAP_PX
        } else {
            0.0
        };
        let avail = (tw - gap).max(0.0);
        let bid_w = avail * r;
        let ask_w = (avail - bid_w).max(0.0);
        let tx = track_rect.origin.x.value();
        let ty = track_rect.origin.y.value();
        let ask_x = tx + bid_w + gap;

        window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::Opacity, 1.0);
        window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::Opacity, 1.0);

        if snap || rect_changed || !self.imbalance_initialized {
            window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::RectX, tx);
            window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::RectW, bid_w);
            window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::RectX, ask_x);
            window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::RectW, ask_w);
            self.imbalance_initialized = true;
            self.imbalance_bid_w = bid_w;
            self.imbalance_ask_x = ask_x;
            self.imbalance_ask_w = ask_w;
        } else if (self.imbalance_bid_w - bid_w).abs() > 0.2
            || (self.imbalance_ask_x - ask_x).abs() > 0.2
            || (self.imbalance_ask_w - ask_w).abs() > 0.2
        {
            let curve = pixel_spring(IMBALANCE_SPRING_STIFFNESS);
            window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::RectX, tx);
            window.animate_scalar(
                Some(self.imbalance_bid_bar),
                PropertyKind::RectW,
                self.imbalance_bid_w,
                bid_w,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.imbalance_ask_bar),
                PropertyKind::RectX,
                self.imbalance_ask_x,
                ask_x,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.imbalance_ask_bar),
                PropertyKind::RectW,
                self.imbalance_ask_w,
                ask_w,
                curve,
                0.0,
            );
            self.imbalance_bid_w = bid_w;
            self.imbalance_ask_x = ask_x;
            self.imbalance_ask_w = ask_w;
        }
    }
}

fn mount_side_pool(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    side: BookSide,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> SidePool {
    let slot = ui.mount_box(parent, side_slot_layout(true), VisualStyle::default());
    ui.set_a11y(
        slot,
        accesskit::Role::List,
        match side {
            BookSide::Ask => SmolStr::new_static("Asks"),
            BookSide::Bid => SmolStr::new_static("Bids"),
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
                    .push(ViewAction::HoverMove(side, position));
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                act_target.borrow_mut().push(ViewAction::HoverLeave(side));
                Propagation::Continue
            }
            RoutedEvent::Scroll { delta_y, .. } if delta_y.is_finite() && delta_y != 0.0 => {
                act_target
                    .borrow_mut()
                    .push(ViewAction::Scroll(side, delta_y));
                Propagation::Stop
            }
            _ => Propagation::Continue,
        });
    let act_bubble = actions;
    ui.window.on_event(slot, EventPhase::Bubble, move |ev, _| {
        if let RoutedEvent::Scroll { delta_y, .. } = ev.event
            && delta_y.is_finite()
            && delta_y != 0.0
        {
            act_bubble
                .borrow_mut()
                .push(ViewAction::Scroll(side, delta_y));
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
    let hover = mount_hover_overlay(ui, hover_layer, side);

    let rows_layout = match side {
        BookSide::Ask => LayoutStyle::default()
            .column_reverse()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        BookSide::Bid => LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
    };
    let rows_layer = ui.mount_box(slot, rows_layout, VisualStyle::default());
    ui.window.set_pointer_transparent(rows_layer, true);

    SidePool {
        side,
        slot,
        bars_layer,
        hover,
        rows_layer,
        rows: Vec::with_capacity(32),
        visible_count: 0,
        last_rect: LogicalRect::ZERO,
        last_logical_row_h: logical_row_height(&ui.theme),
        last_eff_row_h: effective_row_height(ui.window, &ui.theme),
        shown: true,
        prev_prices_scratch: Vec::with_capacity(32),
        flash_scratch: Vec::with_capacity(32),
    }
}

fn mount_hover_overlay(ui: &mut UiContext<'_>, parent: NodeId, side: BookSide) -> HoverOverlayDom {
    let side_col = ui.theme.market_color(matches!(side, BookSide::Bid));
    let range_veil = mount_motion_quad(
        ui,
        parent,
        VisualStyle::default().with_background(Color::WHITE.with_opacity(HOVER_RANGE_OPACITY)),
    );
    let edge_row = mount_motion_quad(
        ui,
        parent,
        VisualStyle::default().with_background(Color::WHITE.with_opacity(HOVER_EDGE_ROW_OPACITY)),
    );
    let edge_line = mount_motion_quad(
        ui,
        parent,
        VisualStyle::default().with_background(side_col.with_opacity(HOVER_EDGE_LINE_OPACITY)),
    );
    HoverOverlayDom {
        range_veil,
        edge_row,
        edge_line,
        range_visible: false,
        edge_visible: false,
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

fn mount_imbalance_segment(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    mount_motion_quad(
        ui,
        parent,
        VisualStyle::default()
            .with_background(color)
            .with_radius(ui.theme.radius.xs),
    )
}

fn ensure_side_pool_capacity(
    ui: &mut UiContext<'_>,
    theme: &Theme,
    pool: &mut SidePool,
    required: usize,
    row_h: f32,
) {
    if pool.rows.len() >= required {
        return;
    }
    let side_col = theme.market_color(matches!(pool.side, BookSide::Bid));
    let bar_vis = depth_bar_visual(side_col);
    let price_ts = numeric_text_style(theme, side_col, TextAlign::Start);
    let amount_ts = numeric_text_style(theme, theme.palette.text_primary, TextAlign::End);
    let total_ts = numeric_text_style(theme, theme.palette.text_muted, TextAlign::End);

    while pool.rows.len() < required {
        let bar_node = mount_motion_quad(ui, pool.bars_layer, bar_vis.clone());
        let row_node = ui.mount_box(
            pool.rows_layer,
            data_row_layout(row_h),
            VisualStyle::default().with_opacity(0.0),
        );
        ui.window.set_pointer_transparent(row_node, true);
        ui.set_a11y_hidden(row_node, true);

        let price_node = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            price_ts.clone(),
            price_col_layout(),
        );
        ui.window.set_pointer_transparent(price_node, true);
        ui.set_a11y_hidden(price_node, true);

        let amount_node = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            amount_ts.clone(),
            amount_col_layout(),
        );
        ui.window.set_pointer_transparent(amount_node, true);
        ui.set_a11y_hidden(amount_node, true);

        let total_node = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            total_ts.clone(),
            total_col_layout(),
        );
        ui.window.set_pointer_transparent(total_node, true);
        ui.set_a11y_hidden(total_node, true);

        pool.rows.push(RowSlotDom {
            bar_node,
            row_node,
            price_node,
            amount_node,
            total_node,
            active: false,
            bound_price: None,
            last_amount: None,
            last_total: None,
            last_step_places: u32::MAX,
            last_qty_places: u32::MAX,
            width_initialized: false,
            target_x: 0.0,
            target_w: 0.0,
            last_y: 0.0,
            last_h: 0.0,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_side_pool(
    ui: &mut UiContext<'_>,
    theme: &Theme,
    pool: &mut SidePool,
    all_levels: &[GroupedLevel],
    visible_levels: &[GroupedLevel],
    cap: usize,
    step_places: u32,
    qty_places: u32,
    now_s: f64,
    allow_flash: bool,
    snap_widths: bool,
    reduce_motion: bool,
    force_styles: bool,
    flash: &mut DepthFlashTracker,
) {
    let logical_h = logical_row_height(theme);
    let eff_row_h = effective_row_height(ui.window, theme);
    let bar_inset = row_inset_logical(ui.window);
    ensure_side_pool_capacity(ui, theme, pool, cap, logical_h);

    let slot_rect = ui.window.node_screen_rect(pool.slot);
    let rect_changed = !rects_close(slot_rect, pool.last_rect);
    let logical_h_changed = (logical_h - pool.last_logical_row_h).abs() > 0.05;
    let eff_h_changed = (eff_row_h - pool.last_eff_row_h).abs() > 0.01;
    pool.last_rect = slot_rect;
    pool.last_logical_row_h = logical_h;
    pool.last_eff_row_h = eff_row_h;

    if logical_h_changed {
        let lay = data_row_layout(logical_h);
        for slot in &pool.rows {
            let _ = ui.window.set_layout_style(slot.row_node, lay.clone());
        }
    }

    pool.prev_prices_scratch.clear();
    for slot in pool.rows.iter().take(visible_levels.len()) {
        pool.prev_prices_scratch.push(slot.bound_price);
    }

    flash.reconcile_side(
        pool.side,
        all_levels,
        visible_levels,
        &pool.prev_prices_scratch,
        now_s,
        allow_flash,
        reduce_motion,
        &mut pool.flash_scratch,
    );

    let side_col = theme.market_color(matches!(pool.side, BookSide::Bid));
    let price_ts = numeric_text_style(theme, side_col, TextAlign::Start);
    let amount_ts = numeric_text_style(theme, theme.palette.text_primary, TextAlign::End);
    let total_ts = numeric_text_style(theme, theme.palette.text_muted, TextAlign::End);
    let dim_col = theme.palette.text_dim;
    let side_prefix = match pool.side {
        BookSide::Ask => "Ask",
        BookSide::Bid => "Bid",
    };

    let has_rect = slot_rect.size.width.value() > 1.0 && slot_rect.size.height.value() > 1.0;
    let right_edge = slot_rect.origin.x.value() + slot_rect.size.width.value();
    let width_curve = pixel_spring(DEPTH_SPRING_STIFFNESS);
    let snap = snap_widths || rect_changed || logical_h_changed || eff_h_changed || reduce_motion;

    pool.visible_count = visible_levels.len();

    for (idx, level) in visible_levels.iter().enumerate() {
        let slot = &mut pool.rows[idx];
        if !slot.active {
            slot.active = true;
            let _ = ui
                .window
                .set_visual_style(slot.row_node, VisualStyle::default());
            ui.window.set_a11y_hidden(slot.row_node, false);
        }

        let price_dirty = force_styles
            || slot.bound_price != Some(level.price)
            || slot.last_step_places != step_places;
        let amount_dirty = force_styles
            || slot.last_amount != Some(level.amount)
            || slot.last_qty_places != qty_places;
        let total_dirty = force_styles
            || slot.last_total != Some(level.total)
            || slot.last_qty_places != qty_places;

        let mut a11y_price = None;
        let mut a11y_amount = None;

        if price_dirty {
            let text = format_decimal_places(level.price, step_places);
            a11y_price = Some(text.clone());
            ui.window.set_text_content_paint_only(
                slot.price_node,
                TextContent::styled(text, price_ts.clone()),
            );
            slot.bound_price = Some(level.price);
            slot.last_step_places = step_places;
        }
        if amount_dirty {
            let text = format_decimal_places(level.amount, qty_places);
            let spans = trailing_zero_spans(&text, dim_col);
            a11y_amount = Some(text.clone());
            ui.window.set_text_content_paint_only(
                slot.amount_node,
                TextContent {
                    text,
                    spans,
                    style_override: Some(amount_ts.clone()),
                    version: 1,
                },
            );
            slot.last_amount = Some(level.amount);
        }
        if total_dirty {
            let text = format_decimal_places(level.total, qty_places);
            ui.window.set_text_content_paint_only(
                slot.total_node,
                TextContent::styled(text, total_ts.clone()),
            );
            slot.last_total = Some(level.total);
        }
        slot.last_qty_places = qty_places;

        if price_dirty || amount_dirty {
            let p_txt =
                a11y_price.unwrap_or_else(|| format_decimal_places(level.price, step_places));
            let a_txt =
                a11y_amount.unwrap_or_else(|| format_decimal_places(level.amount, qty_places));
            ui.window.set_a11y(
                slot.row_node,
                accesskit::Role::ListItem,
                format_smolstr!("{side_prefix} {p_txt} {a_txt}"),
                None,
            );
        }

        if has_rect {
            let (row_y, row_actual_h) = row_node_vertical_span(
                ui.window,
                Some(slot.row_node),
                pool.side,
                slot_rect,
                eff_row_h,
                idx,
            );
            let bar_y = row_y + bar_inset;
            let bar_h = (row_actual_h - bar_inset * 2.0).max(2.0);
            let target_w = if level.depth_ratio > 0.002 {
                (slot_rect.size.width.value() * level.depth_ratio.clamp(0.0, 1.0)).max(2.0)
            } else {
                0.0
            };
            let target_x = right_edge - target_w;

            if (slot.last_y - bar_y).abs() > 0.05 || !slot.width_initialized {
                ui.window
                    .set_motion_scalar(slot.bar_node, PropertyKind::RectY, bar_y);
                slot.last_y = bar_y;
            }
            if (slot.last_h - bar_h).abs() > 0.05 || !slot.width_initialized {
                ui.window
                    .set_motion_scalar(slot.bar_node, PropertyKind::RectH, bar_h);
                slot.last_h = bar_h;
            }
            if snap || !slot.width_initialized {
                ui.window
                    .set_motion_scalar(slot.bar_node, PropertyKind::RectX, target_x);
                ui.window
                    .set_motion_scalar(slot.bar_node, PropertyKind::RectW, target_w);
                slot.width_initialized = true;
                slot.target_x = target_x;
                slot.target_w = target_w;
            } else if (slot.target_w - target_w).abs() > 0.25
                || (slot.target_x - target_x).abs() > 0.25
            {
                ui.window.animate_scalar(
                    Some(slot.bar_node),
                    PropertyKind::RectX,
                    slot.target_x,
                    target_x,
                    width_curve,
                    0.0,
                );
                ui.window.animate_scalar(
                    Some(slot.bar_node),
                    PropertyKind::RectW,
                    slot.target_w,
                    target_w,
                    width_curve,
                    0.0,
                );
                slot.target_x = target_x;
                slot.target_w = target_w;
            }

            let flash_action = pool
                .flash_scratch
                .get(idx)
                .copied()
                .unwrap_or(SlotFlashAction::EnsureRest);
            apply_slot_flash(ui.window, slot.bar_node, flash_action);
        } else {
            ui.window
                .set_motion_scalar(slot.bar_node, PropertyKind::RectW, 0.0);
            ui.window
                .set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 0.0);
            slot.width_initialized = false;
        }
    }

    for slot in pool.rows.iter_mut().skip(visible_levels.len()) {
        deactivate_row_slot(ui.window, slot);
    }
}

fn apply_slot_flash(window: &mut Window, bar_node: NodeId, action: SlotFlashAction) {
    match action {
        SlotFlashAction::TriggerFresh => {
            window.clear_motion_property(bar_node, PropertyKind::Opacity);
            window.animate_scalar(
                Some(bar_node),
                PropertyKind::Opacity,
                DEPTH_BAR_FLASH_PEAK_OPACITY,
                DEPTH_BAR_REST_OPACITY,
                TransitionCurve::Timed {
                    duration_s: DEPTH_FLASH_DURATION_S,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
        SlotFlashAction::KeepRunning => {}
        SlotFlashAction::TransferRemaining {
            from_opacity,
            remaining_s,
        } => {
            window.clear_motion_property(bar_node, PropertyKind::Opacity);
            window.animate_scalar(
                Some(bar_node),
                PropertyKind::Opacity,
                from_opacity,
                DEPTH_BAR_REST_OPACITY,
                TransitionCurve::Timed {
                    duration_s: remaining_s,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
        SlotFlashAction::EnsureRest => {
            window.set_motion_scalar(bar_node, PropertyKind::Opacity, DEPTH_BAR_REST_OPACITY);
        }
    }
}

fn deactivate_row_slot(window: &mut Window, slot: &mut RowSlotDom) {
    if !slot.active && !slot.width_initialized {
        return;
    }
    slot.active = false;
    slot.bound_price = None;
    slot.last_amount = None;
    slot.last_total = None;
    slot.width_initialized = false;
    slot.target_w = 0.0;
    let _ = window.set_visual_style(slot.row_node, VisualStyle::default().with_opacity(0.0));
    window.set_a11y_hidden(slot.row_node, true);
    window.set_text_paint_only(slot.price_node, "");
    window.set_text_paint_only(slot.amount_node, "");
    window.set_text_paint_only(slot.total_node, "");
    window.set_motion_scalar(slot.bar_node, PropertyKind::RectW, 0.0);
    window.set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 0.0);
}

fn clear_side_pool(window: &mut Window, pool: &mut SidePool) {
    pool.visible_count = 0;
    for slot in &mut pool.rows {
        deactivate_row_slot(window, slot);
    }
    hide_hover_overlay(window, &mut pool.hover);
}

fn restyle_side_pool(window: &mut Window, theme: &Theme, pool: &mut SidePool, row_h: f32) {
    let side_col = theme.market_color(matches!(pool.side, BookSide::Bid));
    let bar_vis = depth_bar_visual(side_col);
    let _ = window.set_visual_style(
        pool.hover.edge_line,
        VisualStyle::default().with_background(side_col.with_opacity(HOVER_EDGE_LINE_OPACITY)),
    );
    let lay = data_row_layout(row_h);
    for slot in &mut pool.rows {
        let _ = window.set_visual_style(slot.bar_node, bar_vis.clone());
        let _ = window.set_layout_style(slot.row_node, lay.clone());
    }
}

fn sync_side_hover_overlay(
    window: &mut Window,
    pool: &mut SidePool,
    target: Option<HoverTarget>,
    total_levels: usize,
    scroll_offset: usize,
    eff_row_h: f32,
    hairline: f32,
) {
    let Some(target) = target else {
        hide_hover_overlay(window, &mut pool.hover);
        return;
    };
    if !pool.shown || total_levels == 0 || pool.visible_count == 0 {
        hide_hover_overlay(window, &mut pool.hover);
        return;
    }
    let rect = window.node_screen_rect(pool.slot);
    if rect.size.width.value() <= 1.0 || rect.size.height.value() <= 1.0 {
        hide_hover_overlay(window, &mut pool.hover);
        return;
    }

    let max_rank = target.rank.min(total_levels - 1);
    if max_rank < scroll_offset {
        hide_hover_overlay(window, &mut pool.hover);
        return;
    }

    let vis_end_slot = (max_rank - scroll_offset).min(pool.visible_count - 1);
    let (first_y, first_h) = row_node_vertical_span(
        window,
        pool.rows.first().map(|s| s.row_node),
        pool.side,
        rect,
        eff_row_h,
        0,
    );
    let (end_y, end_h) = row_node_vertical_span(
        window,
        pool.rows.get(vis_end_slot).map(|s| s.row_node),
        pool.side,
        rect,
        eff_row_h,
        vis_end_slot,
    );
    let (range_y, range_h) = match pool.side {
        BookSide::Ask => (end_y, (first_y + first_h - end_y).max(0.0)),
        BookSide::Bid => (first_y, (end_y + end_h - first_y).max(0.0)),
    };

    set_motion_rect(
        window,
        pool.hover.range_veil,
        rect.origin.x.value(),
        range_y,
        rect.size.width.value(),
        range_h,
    );
    window.set_motion_scalar(pool.hover.range_veil, PropertyKind::Opacity, 1.0);
    pool.hover.range_visible = true;

    if max_rank < scroll_offset + pool.visible_count {
        let edge_slot = max_rank - scroll_offset;
        let (edge_y, edge_h) = row_node_vertical_span(
            window,
            pool.rows.get(edge_slot).map(|s| s.row_node),
            pool.side,
            rect,
            eff_row_h,
            edge_slot,
        );
        let edge_opacity = if pool.side == target.side { 1.0 } else { 0.72 };
        set_motion_rect(
            window,
            pool.hover.edge_row,
            rect.origin.x.value(),
            edge_y,
            rect.size.width.value(),
            edge_h,
        );
        window.set_motion_scalar(pool.hover.edge_row, PropertyKind::Opacity, edge_opacity);

        let line_y = match pool.side {
            BookSide::Ask => edge_y,
            BookSide::Bid => edge_y + edge_h - hairline,
        };
        set_motion_rect(
            window,
            pool.hover.edge_line,
            rect.origin.x.value(),
            line_y,
            rect.size.width.value(),
            hairline,
        );
        window.set_motion_scalar(pool.hover.edge_line, PropertyKind::Opacity, 1.0);
        pool.hover.edge_visible = true;
    } else if pool.hover.edge_visible {
        pool.hover.edge_visible = false;
        window.set_motion_scalar(pool.hover.edge_row, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(pool.hover.edge_row, PropertyKind::RectW, 0.0);
        window.set_motion_scalar(pool.hover.edge_line, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(pool.hover.edge_line, PropertyKind::RectW, 0.0);
    }
}

fn hide_hover_overlay(window: &mut Window, hover: &mut HoverOverlayDom) {
    if hover.range_visible {
        hover.range_visible = false;
        window.set_motion_scalar(hover.range_veil, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(hover.range_veil, PropertyKind::RectW, 0.0);
    }
    if hover.edge_visible {
        hover.edge_visible = false;
        window.set_motion_scalar(hover.edge_row, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(hover.edge_row, PropertyKind::RectW, 0.0);
        window.set_motion_scalar(hover.edge_line, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(hover.edge_line, PropertyKind::RectW, 0.0);
    }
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
    mode: OrderBookDisplayMode,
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
                .size(px(5.0), px(2.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_radius(ui.theme.radius.none),
        );
        ui.window.set_pointer_transparent(left, true);
        ui.set_a11y_hidden(left, true);
        let right = ui.mount_box(
            row,
            LayoutStyle::default()
                .size(px(7.0), px(2.0))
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
        let left_col = match dom.mode {
            OrderBookDisplayMode::Both => {
                if idx < 2 {
                    down
                } else {
                    up
                }
            }
            OrderBookDisplayMode::BidsOnly => up,
            OrderBookDisplayMode::AsksOnly => down,
        }
        .with_opacity(alpha);
        let _ = window.set_visual_style(
            dom.left_bars[idx],
            VisualStyle::default()
                .with_background(left_col)
                .with_radius(theme.radius.none),
        );
        let _ = window.set_visual_style(
            dom.right_bars[idx],
            VisualStyle::default()
                .with_background(neutral)
                .with_radius(theme.radius.none),
        );
    }

    let hover_bg = if active {
        blend_over(p.hover_veil, bg)
    } else {
        p.hover_veil
    };
    let press_bg = blend_over(p.active_veil, bg);
    let st = ui::style::NodeStateStyle::default()
        .with_rest(
            ui::style::StateStyleTarget::default()
                .with_fill(bg)
                .with_border_color(border)
                .with_scale(1.0),
        )
        .with_hover(
            ui::style::StateStyleTarget::default()
                .with_fill(hover_bg)
                .with_border_color(border)
                .with_scale(1.0),
        )
        .with_pressed(
            ui::style::StateStyleTarget::default()
                .with_fill(press_bg)
                .with_border_color(border)
                .with_scale(theme.motion.press_scale),
        )
        .with_focus_ring(theme.focus_ring())
        .with_durations(theme.motion.hover_duration_s, theme.motion.press_duration_s);
    window.set_state_style(dom.root, st);
}

fn side_row_y(side: BookSide, slot_rect: LogicalRect, eff_row_h: f32, slot_idx: usize) -> f32 {
    match side {
        BookSide::Ask => {
            slot_rect.origin.y.value() + slot_rect.size.height.value()
                - (slot_idx + 1) as f32 * eff_row_h
        }
        BookSide::Bid => slot_rect.origin.y.value() + slot_idx as f32 * eff_row_h,
    }
}

fn logical_row_height(theme: &Theme) -> f32 {
    theme.chrome.compact_row_height.value().max(16.0)
}

pub fn effective_row_height(window: &Window, theme: &Theme) -> f32 {
    let logical_h = logical_row_height(theme);
    let dpr = window.scale().value().max(1.0);
    scale_logical_length(logical_h, dpr) / dpr
}

fn row_inset_logical(window: &Window) -> f32 {
    let dpr = window.scale().value().max(1.0);
    snap_hairline_px(1.0, dpr) / dpr
}

fn row_node_vertical_span(
    window: &Window,
    row_node: Option<NodeId>,
    side: BookSide,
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
    (side_row_y(side, slot_rect, eff_row_h, slot_idx), eff_row_h)
}

fn side_bar_alignment_stale(window: &Window, pool: &SidePool, inset: f32) -> bool {
    if !pool.shown || pool.visible_count == 0 {
        return false;
    }
    let check = |idx: usize| {
        let Some(slot) = pool.rows.get(idx) else {
            return false;
        };
        if !slot.width_initialized {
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

fn depth_bar_visual(side_col: Color) -> VisualStyle {
    VisualStyle::default().with_gradient(GradientStyle {
        kind: GradientKind::Horizontal,
        start: side_col.with_opacity(0.06),
        end: side_col.with_opacity(0.34),
    })
}

fn divider_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width_percent(1.0)
        .height(px(1.0))
        .flex_shrink(0.0);
    if shown { base } else { base.display_none() }
}

fn side_slot_layout(shown: bool) -> LayoutStyle {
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

fn header_row_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HEADER_HEIGHT_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn data_row_layout(row_h: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(row_h))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn price_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.1)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn amount_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn total_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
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

fn mid_price_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color).with_weight(600);
    ts.align = TextAlign::Start;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn spread_style(theme: &Theme) -> TextStyle {
    let mut ts = theme
        .text_style(TextRole::Meta, theme.palette.text_muted)
        .tabular();
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn imbalance_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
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

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= 0.25
        && (a.origin.y.value() - b.origin.y.value()).abs() <= 0.25
        && (a.size.width.value() - b.size.width.value()).abs() <= 0.25
        && (a.size.height.value() - b.size.height.value()).abs() <= 0.25
}

fn hover_card_label_style(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_card_value_style(theme: &Theme, color: Color) -> TextStyle {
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
            .height(px(20.0))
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
            .width(px(86.0))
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

pub struct OrderBookHoverCard {
    handle: PersistentHoverCardHandle,
    nodes: [NodeId; 6],
    last_avg_side: Option<BookSide>,
    last_labels: (SmolStr, SmolStr, SmolStr),
    applied_labels: (SmolStr, SmolStr, SmolStr),
    last_values: (SmolStr, SmolStr, SmolStr),
}

impl OrderBookHoverCard {
    pub fn mount(ui: &mut UiContext<'_>) -> Self {
        let theme = ui.theme.clone();
        let sp = theme.spacing;
        let lbl_ts = hover_card_label_style(&theme);
        let prim_ts = hover_card_value_style(&theme, theme.palette.text_primary);
        let mut built_nodes = None;
        let empty = SmolStr::new_static("");

        let handle = HoverCard::new()
            .side(PopupSide::Left)
            .align(PopupAlign::Center)
            .offset(8.0)
            .margin(6.0)
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::xy(sp.md, sp.xs))
            .mount_persistent(ui, |c, root| {
                let (l0, v0) = mount_hover_metric_row(
                    c,
                    root,
                    empty.clone(),
                    empty.clone(),
                    &lbl_ts,
                    &prim_ts,
                );
                let (l1, v1) = mount_hover_metric_row(
                    c,
                    root,
                    empty.clone(),
                    empty.clone(),
                    &lbl_ts,
                    &prim_ts,
                );
                let (l2, v2) =
                    mount_hover_metric_row(c, root, empty.clone(), empty, &lbl_ts, &prim_ts);
                built_nodes = Some([l0, v0, l1, v1, l2, v2]);
            });

        Self {
            handle,
            nodes: built_nodes.expect("order book hover card nodes"),
            last_avg_side: None,
            last_labels: (
                SmolStr::new_static(""),
                SmolStr::new_static(""),
                SmolStr::new_static(""),
            ),
            applied_labels: (
                SmolStr::new_static(""),
                SmolStr::new_static(""),
                SmolStr::new_static(""),
            ),
            last_values: (
                SmolStr::new_static(""),
                SmolStr::new_static(""),
                SmolStr::new_static(""),
            ),
        }
    }

    pub const fn root(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.handle.root())
        } else {
            None
        }
    }

    pub fn update_labels(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        avg: SmolStr,
        sum: SmolStr,
        total: SmolStr,
    ) {
        self.last_labels = (avg, sum, total);
        if !self.handle.is_visible() || !window.is_alive(self.handle.root()) {
            return;
        }
        self.sync_label_nodes(window, theme);
    }

    fn sync_label_nodes(&mut self, window: &mut Window, theme: &Theme) {
        let lbl_ts = hover_card_label_style(theme);
        if self.applied_labels.0 != self.last_labels.0 {
            self.applied_labels.0 = self.last_labels.0.clone();
            window.set_text_content_paint_only(
                self.nodes[0],
                TextContent::styled(self.last_labels.0.clone(), lbl_ts.clone()),
            );
        }
        if self.applied_labels.1 != self.last_labels.1 {
            self.applied_labels.1 = self.last_labels.1.clone();
            window.set_text_content_paint_only(
                self.nodes[2],
                TextContent::styled(self.last_labels.1.clone(), lbl_ts.clone()),
            );
        }
        if self.applied_labels.2 != self.last_labels.2 {
            self.applied_labels.2 = self.last_labels.2.clone();
            window.set_text_content_paint_only(
                self.nodes[4],
                TextContent::styled(self.last_labels.2.clone(), lbl_ts),
            );
        }
    }

    pub fn apply_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.handle.root()) {
            return;
        }
        self.handle.apply_theme(window, theme);
        let lbl_ts = hover_card_label_style(theme);
        let prim_ts = hover_card_value_style(theme, theme.palette.text_primary);
        let avg_col = match self.last_avg_side {
            Some(side) => theme.market_color(matches!(side, BookSide::Bid)),
            None => theme.palette.text_primary,
        };
        let avg_ts = hover_card_value_style(theme, avg_col);
        if self.handle.is_visible() {
            self.applied_labels = self.last_labels.clone();
            window.set_text_content_paint_only(
                self.nodes[0],
                TextContent::styled(self.last_labels.0.clone(), lbl_ts.clone()),
            );
            window.set_text_content_paint_only(
                self.nodes[2],
                TextContent::styled(self.last_labels.1.clone(), lbl_ts.clone()),
            );
            window.set_text_content_paint_only(
                self.nodes[4],
                TextContent::styled(self.last_labels.2.clone(), lbl_ts),
            );
        } else {
            self.applied_labels = (
                SmolStr::new_static(""),
                SmolStr::new_static(""),
                SmolStr::new_static(""),
            );
            window.set_text_paint_only(self.nodes[0], "");
            window.set_text_paint_only(self.nodes[2], "");
            window.set_text_paint_only(self.nodes[4], "");
        }
        window.set_text_content_paint_only(
            self.nodes[1],
            TextContent::styled(self.last_values.0.clone(), avg_ts),
        );
        window.set_text_content_paint_only(
            self.nodes[3],
            TextContent::styled(self.last_values.1.clone(), prim_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.nodes[5],
            TextContent::styled(self.last_values.2.clone(), prim_ts),
        );
    }

    pub fn show(
        &mut self,
        ui: &mut UiContext<'_>,
        anchor: NodeId,
        side: BookSide,
        avg: SmolStr,
        sum: SmolStr,
        total: SmolStr,
    ) {
        let theme = ui.theme.clone();
        self.sync_label_nodes(ui.window, &theme);

        let side_changed = self.last_avg_side != Some(side);
        if self.last_values.0 != avg || side_changed {
            self.last_values.0 = avg.clone();
            self.last_avg_side = Some(side);
            let avg_col = theme.market_color(matches!(side, BookSide::Bid));
            ui.window.set_text_content_paint_only(
                self.nodes[1],
                TextContent::styled(avg, hover_card_value_style(&theme, avg_col)),
            );
        }
        if self.last_values.1 != sum {
            self.last_values.1 = sum.clone();
            ui.window.set_text_content_paint_only(
                self.nodes[3],
                TextContent::styled(
                    sum,
                    hover_card_value_style(&theme, theme.palette.text_primary),
                ),
            );
        }
        if self.last_values.2 != total {
            self.last_values.2 = total.clone();
            ui.window.set_text_content_paint_only(
                self.nodes[5],
                TextContent::styled(
                    total,
                    hover_card_value_style(&theme, theme.palette.text_primary),
                ),
            );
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
