use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

use data_core::{decimal::Decimal, time::UnixMillis};
use i18n::t;
use market_model::{market::PositionSide, venue::VenueId};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::{LocalLayer, Window},
    color::Color,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, IconButton, IconButtonHandle, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        overlay::{HoverCard, PersistentHoverCardHandle, Popover, PopoverHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{MultiSelect, MultiSelectHandle, Select, SelectHandle, SelectOption},
    },
    event::{KeyCode, PointerButton},
    finance::mode_glyph::{MarketModeGlyph, MarketModeGlyphHandle, MarketModeGlyphKind},
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{attach_button_motion, wire_click_handler},
        surface::Separator,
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
    config::{
        AudioMinNotional, LiquidationsConfig, LiquidationsDisplayMode, MinNotionalFilter,
        StatsTimeWindow,
    },
    engine::{
        LiquidationTier, LiquidationsEngine, ListingId, RawOrder, ScaleMetrics, StreamLane,
        WindowSummary,
    },
    flash::{FlashCandidate, FlashReconcileFlags, LiquidationsFlashTracker, SlotFlashAction},
    format::{
        find_trailing_zero_start, format_order_base_qty, format_order_price, format_ratio_percent,
        format_time_ms, format_time_sec, format_usd_notional_compact, grid_a11y_label,
        venue_brand_icon, venue_display_name,
    },
};

pub const HEADER_HEIGHT_PX: f32 = 24.0;
pub const SUMMARY_BAR_HEIGHT_PX: f32 = 28.0;
pub const MEDIUM_BREAKPOINT_PX: f32 = 440.0;
pub const WIDE_BREAKPOINT_PX: f32 = 600.0;
pub const SPLIT_TIME_BREAKPOINT_PX: f32 = 580.0;
pub const SUMMARY_USD_BREAKPOINT_PX: f32 = 460.0;

const FILTER_BAR_PAD_X_PX: f32 = 6.0;
const FILTER_BAR_GAP_PX: f32 = 4.0;
const BANNER_ALLOWANCE_PX: f32 = 44.0;
const LARGE_ACCENT_WIDTH_PX: f32 = 2.0;
const WHALE_ACCENT_WIDTH_PX: f32 = 3.0;
const DOMINANCE_BAR_HEIGHT_INNER_PX: f32 = 6.0;
const DOMINANCE_GAP_PX: f32 = 1.5;
const DOMINANCE_SPRING_STIFFNESS: f64 = 300.0;
const HOVER_ROW_OPACITY: f32 = 0.036;
const HOVER_EDGE_LINE_OPACITY: f32 = 0.45;
const FILTER_POPOVER_WIDTH_PX: f32 = 320.0;
const FILTER_LABEL_WIDTH_PX: f32 = 68.0;
const FILTER_CONTROL_WIDTH_PX: f32 = 228.0;
const CHIP_MAX_WIDTH_PX: f32 = 126.0;

pub fn filter_control_height(theme: &Theme) -> f32 {
    theme.chrome.control_xs.value()
}

pub fn filter_bar_height(theme: &Theme) -> f32 {
    theme.chrome.pane_toolbar.value()
}

fn fixed_body_chrome_px(theme: &Theme) -> f32 {
    filter_bar_height(theme) + 1.0 + HEADER_HEIGHT_PX + 1.0 + 1.0 + SUMMARY_BAR_HEIGHT_PX
}

pub const fn split_time_breakpoint_px() -> f32 {
    SPLIT_TIME_BREAKPOINT_PX
}

fn pixel_spring(stiffness: f64) -> TransitionCurve {
    let mut cfg = SpringConfig::critical(stiffness, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    TransitionCurve::Spring(cfg)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnifiedWidthTier {
    Narrow,
    Medium,
    Wide,
}

impl UnifiedWidthTier {
    pub fn from_width(width: f32) -> Self {
        if width >= WIDE_BREAKPOINT_PX {
            Self::Wide
        } else if width >= MEDIUM_BREAKPOINT_PX {
            Self::Medium
        } else {
            Self::Narrow
        }
    }

    pub const fn shows_qty(self) -> bool {
        matches!(self, Self::Wide)
    }

    pub const fn uses_ms_time(self) -> bool {
        matches!(self, Self::Wide)
    }
}

#[derive(Clone, Debug)]
pub struct RowContextMenuParams {
    pub position: LogicalPoint,
    pub venue: VenueId,
    pub unified_symbol: SmolStr,
    pub has_active_filters: bool,
}

#[derive(Clone, Copy, Debug)]
struct StreamPoolInit {
    lane: StreamLane,
    split_mode: bool,
    shown: bool,
    width_tier: UnifiedWidthTier,
    split_show_time: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct SyncLaneParams {
    pub lane: StreamLane,
    pub scroll_offset: usize,
    pub missed_live_count: usize,
    pub cap: usize,
    pub tz_offset: UtcOffset,
    pub scale: ScaleMetrics,
    pub allow_flash: bool,
    pub force_styles: bool,
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    SelectDisplayMode(LiquidationsDisplayMode),
    ToggleAudioMenu,
    ToggleAudioEnabled,
    SelectAudioThreshold(AudioMinNotional),
    ToggleFilterPopover,
    SetSelectedVenues(Vec<VenueId>),
    SelectMinNotional(MinNotionalFilter),
    RemoveSelectedSymbol(SmolStr),
    ResetAllFilters,
    OpenSymbolPicker,
    SelectStatsWindow(StatsTimeWindow),
    Scroll(StreamLane, f32),
    SetScroll(StreamLane, usize),
    JumpToLatest(StreamLane),
    HoverMove(StreamLane, LogicalPoint),
    HoverLeave(StreamLane),
    OpenRowContextMenu(StreamLane, LogicalPoint),
    ContextFilterSymbol(SmolStr),
    ContextFilterVenue(VenueId),
    ContextCopySymbol(SmolStr),
    ContextClearFilters,
    EscapePressed,
    PopupDismissed(PopupId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverTarget {
    pub lane: StreamLane,
    pub index: usize,
    pub visible_slot: usize,
    pub order_id: u64,
}

#[derive(Clone, Copy, Debug)]
struct OverlayQuadPair {
    row_veil: NodeId,
    edge_line: NodeId,
    visible: bool,
    last_positive: Option<bool>,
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
    tier_accent: NodeId,
    row_node: NodeId,
    venue_icon: NodeId,
    symbol_node: NodeId,
    side_badge_box: NodeId,
    side_badge_text: NodeId,
    price_node: NodeId,
    qty_node: NodeId,
    notional_node: NodeId,
    time_node: NodeId,
    active: bool,
    bound_id: Option<u64>,
    last_listing_id: Option<ListingId>,
    last_venue_icon: Option<IconName>,
    last_symbol_text: SmolStr,
    last_side: Option<PositionSide>,
    last_tier: LiquidationTier,
    last_price: Option<Decimal>,
    last_qty: Option<Decimal>,
    last_notional: Option<Decimal>,
    last_ts: Option<UnixMillis>,
    last_tz_secs: i32,
    last_ms_time: bool,
    last_bar_positive: Option<bool>,
    last_bar_tier: LiquidationTier,
    last_flash_positive: Option<bool>,
    flash_active: bool,
    accent_width: f32,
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
    hover: OverlayQuadPair,
    hover_slot: Option<usize>,
    rows_layer: NodeId,
    jump_pill: JumpPillDom,
    scrollbar: OverlayScrollbarHandle,
    row_h_cell: Rc<Cell<f32>>,
    rows: Vec<RowSlotDom>,
    visible_count: usize,
    last_rect: LogicalRect,
    last_logical_row_h: f32,
    last_eff_row_h: f32,
    width_tier: UnifiedWidthTier,
    split_show_time: bool,
    shown: bool,
    prev_ids_scratch: Vec<Option<u64>>,
    visible_scratch: Vec<RawOrder>,
    flash_scratch: Vec<SlotFlashAction>,
}

struct SymbolChipSlot {
    root: NodeId,
    label: NodeId,
    remove_btn: NodeId,
    remove_icon: NodeId,
    symbol: Rc<RefCell<Option<SmolStr>>>,
    visible: bool,
    last_sym: SmolStr,
    last_offline: bool,
}

struct SymbolOverflowBadge {
    root: NodeId,
    label: NodeId,
    visible: bool,
    last_count: usize,
}

struct FilterPanelDom {
    popover_venues: Vec<VenueId>,
    venues_shared: Rc<RefCell<Vec<VenueId>>>,
    reset_btn: ButtonHandle,
    venue_select: MultiSelectHandle,
    notional_select: SelectHandle,
    symbol_section_label: NodeId,
    select_symbols_btn: ButtonHandle,
    symbol_empty_label: NodeId,
    chip_slots: [SymbolChipSlot; 2],
    overflow_badge: SymbolOverflowBadge,
    last_symbol_count: usize,
    last_empty_visible: bool,
}

enum ActivePopoverKind {
    FilterPanel(Box<FilterPanelDom>),
    AudioMenu {
        toggle_icon: NodeId,
        toggle_label: NodeId,
        toggle_check: NodeId,
        thresholds: [(AudioMinNotional, NodeId); 4],
    },
}

enum ActivePopupDom {
    Popover {
        handle: PopoverHandle,
        kind: Box<ActivePopoverKind>,
    },
    Menu {
        handle: MenuHandle,
    },
}

pub struct LiquidationsView {
    header_slot: NodeId,
    body_root: NodeId,
    audio_btn: IconButtonHandle,
    filter_bar: NodeId,
    mode_seg_slot: NodeId,
    mode_seg: SegmentedControlHandle,
    mode_glyphs: [MarketModeGlyphHandle; 4],
    filter_right: NodeId,
    filter_btn: NodeId,
    filter_icon: NodeId,
    filter_count_label: NodeId,
    filter_divider: NodeId,
    single_header_row: NodeId,
    single_header_instrument: NodeId,
    single_header_price: NodeId,
    single_header_qty: NodeId,
    single_header_notional: NodeId,
    single_header_time: NodeId,
    split_header_row: NodeId,
    split_header_divider: NodeId,
    split_short_header_instrument: NodeId,
    split_short_header_price: NodeId,
    split_short_header_notional: NodeId,
    split_short_header_time: NodeId,
    split_long_header_instrument: NodeId,
    split_long_header_price: NodeId,
    split_long_header_notional: NodeId,
    split_long_header_time: NodeId,
    header_divider: NodeId,
    primary: StreamPool,
    split_container: NodeId,
    split_short: StreamPool,
    split_divider: NodeId,
    split_long: StreamPool,
    empty_notice_wrap: NodeId,
    empty_notice_text: NodeId,
    empty_notice_visible: bool,
    last_empty_notice: SmolStr,
    bottom_divider: NodeId,
    summary_bar: NodeId,
    window_select_slot: NodeId,
    window_btn: NodeId,
    short_metric_node: NodeId,
    dominance_track: NodeId,
    dominance_short_bar: NodeId,
    dominance_long_bar: NodeId,
    long_metric_node: NodeId,
    active_mode: LiquidationsDisplayMode,
    audio_enabled: bool,
    width_tier: UnifiedWidthTier,
    split_show_time: bool,
    summary_show_usd: bool,
    last_filter_count: usize,
    last_short_metric_text: SmolStr,
    last_long_metric_text: SmolStr,
    last_dominance_rect: LogicalRect,
    dominance_initialized: bool,
    dominance_short_w: f32,
    dominance_long_x: f32,
    dominance_long_w: f32,
    active_popup: Option<ActivePopupDom>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
}

impl LiquidationsView {
    pub fn mount(
        body_slot: NodeId,
        header_slot: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &LiquidationsConfig,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let divider_color = p.divider;
        let actions = Rc::new(RefCell::new(Vec::with_capacity(24)));

        let audio_btn = mount_pane_toolbar(
            ui,
            header_slot,
            lang,
            config.audio_enabled,
            Rc::clone(&actions),
        );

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
            grid_a11y_label(lang),
            None,
        );

        let filter_bar =
            ui.mount_surface(body_root, SurfaceRole::FlatRow, filter_bar_layout(&theme));

        let mode_seg_slot = ui.mount_box(
            filter_bar,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let (mode_seg, mode_glyphs) = mount_mode_segmented(
            ui,
            mode_seg_slot,
            lang,
            config.display_mode,
            Rc::clone(&actions),
        );

        let init_width = ui.window.viewport().width.value();

        let filter_right = ui.mount_box(
            filter_bar,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(0.0)
                .gap(px(FILTER_BAR_GAP_PX), px(0.0)),
            VisualStyle::default(),
        );

        let init_filter_count = config.active_filter_count();
        let (filter_btn, filter_icon, filter_count_label) = mount_filter_button(
            ui,
            filter_right,
            lang,
            init_filter_count,
            Rc::clone(&actions),
        );

        let filter_divider = mount_divider(ui, body_root, divider_color);

        let width_tier = UnifiedWidthTier::from_width(init_width);
        let split_show_time = init_width >= SPLIT_TIME_BREAKPOINT_PX;
        let summary_show_usd = init_width >= SUMMARY_USD_BREAKPOINT_PX;

        let muted = p.text_muted;
        let single_header_row = ui.mount_box(
            body_root,
            single_header_row_layout(!config.display_mode.is_split()),
            VisualStyle::default(),
        );
        let single_header_instrument = ui.mount_text_styled(
            single_header_row,
            lang.text("common.instrument"),
            header_text_style(&ui.theme, muted, TextAlign::Start),
            unified_instrument_col_layout(),
        );
        ui.set_a11y(
            single_header_instrument,
            accesskit::Role::ColumnHeader,
            lang.text("common.instrument"),
            None,
        );
        let single_header_price = ui.mount_text_styled(
            single_header_row,
            lang.text("common.price"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            unified_price_col_layout(width_tier),
        );
        ui.set_a11y(
            single_header_price,
            accesskit::Role::ColumnHeader,
            lang.text("common.price"),
            None,
        );
        let single_header_qty = ui.mount_text_styled(
            single_header_row,
            lang.text("widget.liquidations.quantity"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            unified_qty_col_layout(width_tier),
        );
        ui.set_a11y(
            single_header_qty,
            accesskit::Role::ColumnHeader,
            lang.text("widget.liquidations.quantity"),
            None,
        );
        ui.set_a11y_hidden(single_header_qty, !width_tier.shows_qty());
        let single_header_notional = ui.mount_text_styled(
            single_header_row,
            lang.text("widget.liquidations.notional"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            unified_notional_col_layout(width_tier),
        );
        ui.set_a11y(
            single_header_notional,
            accesskit::Role::ColumnHeader,
            lang.text("widget.liquidations.notional"),
            None,
        );
        let single_header_time = ui.mount_text_styled(
            single_header_row,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            unified_time_col_layout(width_tier),
        );
        ui.set_a11y(
            single_header_time,
            accesskit::Role::ColumnHeader,
            lang.text("common.time"),
            None,
        );

        let split_header_row = ui.mount_box(
            body_root,
            split_header_row_layout(config.display_mode.is_split()),
            VisualStyle::default(),
        );
        let split_short_hdr = ui.mount_box(
            split_header_row,
            split_side_header_layout(),
            VisualStyle::default(),
        );
        let split_short_header_instrument = ui.mount_text_styled(
            split_short_hdr,
            lang.text("widget.liquidations.shorts_stream"),
            header_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            split_instrument_col_layout(),
        );
        ui.set_a11y(
            split_short_header_instrument,
            accesskit::Role::ColumnHeader,
            lang.text("widget.liquidations.shorts_stream"),
            None,
        );
        let split_short_header_price = ui.mount_text_styled(
            split_short_hdr,
            lang.text("common.price"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_price_col_layout(),
        );
        let split_short_header_notional = ui.mount_text_styled(
            split_short_hdr,
            lang.text("widget.liquidations.notional"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_notional_col_layout(),
        );
        let split_short_header_time = ui.mount_text_styled(
            split_short_hdr,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_time_col_layout(split_show_time),
        );

        let split_header_divider = ui.mount_box(
            split_header_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let split_long_hdr = ui.mount_box(
            split_header_row,
            split_side_header_layout(),
            VisualStyle::default(),
        );
        let split_long_header_instrument = ui.mount_text_styled(
            split_long_hdr,
            lang.text("widget.liquidations.longs_stream"),
            header_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::Start),
            split_instrument_col_layout(),
        );
        ui.set_a11y(
            split_long_header_instrument,
            accesskit::Role::ColumnHeader,
            lang.text("widget.liquidations.longs_stream"),
            None,
        );
        let split_long_header_price = ui.mount_text_styled(
            split_long_hdr,
            lang.text("common.price"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_price_col_layout(),
        );
        let split_long_header_notional = ui.mount_text_styled(
            split_long_hdr,
            lang.text("widget.liquidations.notional"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_notional_col_layout(),
        );
        let split_long_header_time = ui.mount_text_styled(
            split_long_hdr,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_time_col_layout(split_show_time),
        );

        let header_divider = mount_divider(ui, body_root, divider_color);

        let body_stage = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_height(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let primary = mount_stream_pool(
            ui,
            body_stage,
            StreamPoolInit {
                lane: StreamLane::Primary,
                split_mode: false,
                shown: !config.display_mode.is_split(),
                width_tier,
                split_show_time,
            },
            lang,
            Rc::clone(&actions),
        );

        let split_container = ui.mount_box(
            body_stage,
            split_container_layout(config.display_mode.is_split()),
            VisualStyle::default(),
        );
        let split_short = mount_stream_pool(
            ui,
            split_container,
            StreamPoolInit {
                lane: StreamLane::SplitShort,
                split_mode: true,
                shown: config.display_mode.is_split(),
                width_tier,
                split_show_time,
            },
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
        let split_long = mount_stream_pool(
            ui,
            split_container,
            StreamPoolInit {
                lane: StreamLane::SplitLong,
                split_mode: true,
                shown: config.display_mode.is_split(),
                width_tier,
                split_show_time,
            },
            lang,
            Rc::clone(&actions),
        );

        let empty_notice_wrap = ui.mount_box(
            body_stage,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .column()
                .align_center()
                .justify_center()
                .padding(LogicalEdges::xy(px(16.0), px(8.0)))
                .overflow_hidden(),
            VisualStyle::default().with_opacity(0.0),
        );
        ui.set_local_layer(empty_notice_wrap, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(empty_notice_wrap, true);
        ui.set_a11y_hidden(empty_notice_wrap, true);

        let empty_notice_text = ui.mount_text_styled(
            empty_notice_wrap,
            SmolStr::new_static(""),
            micro_text_style(&ui.theme, p.text_muted, TextAlign::Center),
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        ui.window.set_pointer_transparent(empty_notice_text, true);
        ui.set_a11y_hidden(empty_notice_text, true);

        let bottom_divider = mount_divider(ui, body_root, divider_color);

        let summary_bar = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(SUMMARY_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            summary_bar,
            accesskit::Role::Meter,
            lang.text("widget.liquidations.dominance_meter"),
            Some(SmolStr::new_static("50.0% / 50.0%")),
        );

        let window_select_slot = ui.mount_box(
            summary_bar,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let window_btn = mount_window_select(
            ui,
            window_select_slot,
            lang,
            config.stats_window,
            Rc::clone(&actions),
        );

        let short_metric_node = ui.mount_text_styled(
            summary_bar,
            SmolStr::new_static("50.0%"),
            summary_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            summary_metric_layout(summary_show_usd),
        );

        let dominance_track = ui.mount_box(
            summary_bar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(24.0))
                .height(px(DOMINANCE_BAR_HEIGHT_INNER_PX))
                .relative()
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(divider_color)
                .with_radius(ui.theme.radius.base),
        );
        ui.window.set_pointer_transparent(dominance_track, true);
        let dominance_short_bar =
            mount_dominance_segment(ui, dominance_track, ui.theme.market_color(true));
        let dominance_long_bar =
            mount_dominance_segment(ui, dominance_track, ui.theme.market_color(false));

        let long_metric_node = ui.mount_text_styled(
            summary_bar,
            SmolStr::new_static("50.0%"),
            summary_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::End),
            summary_metric_layout(summary_show_usd),
        );

        let q_root_key = Rc::clone(&actions);
        ui.window
            .on_event(body_root, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::KeyDown {
                    key: KeyCode::Escape,
                    ..
                } = ev.event
                {
                    q_root_key.borrow_mut().push(ViewAction::EscapePressed);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        Self {
            header_slot,
            body_root,
            audio_btn,
            filter_bar,
            mode_seg_slot,
            mode_seg,
            mode_glyphs,
            filter_right,
            filter_btn,
            filter_icon,
            filter_count_label,
            filter_divider,
            single_header_row,
            single_header_instrument,
            single_header_price,
            single_header_qty,
            single_header_notional,
            single_header_time,
            split_header_row,
            split_header_divider,
            split_short_header_instrument,
            split_short_header_price,
            split_short_header_notional,
            split_short_header_time,
            split_long_header_instrument,
            split_long_header_price,
            split_long_header_notional,
            split_long_header_time,
            header_divider,
            primary,
            split_container,
            split_short,
            split_divider,
            split_long,
            empty_notice_wrap,
            empty_notice_text,
            empty_notice_visible: false,
            last_empty_notice: SmolStr::new_static(""),
            bottom_divider,
            summary_bar,
            window_select_slot,
            window_btn,
            short_metric_node,
            dominance_track,
            dominance_short_bar,
            dominance_long_bar,
            long_metric_node,
            active_mode: config.display_mode,
            audio_enabled: config.audio_enabled,
            width_tier,
            split_show_time,
            summary_show_usd,
            last_filter_count: init_filter_count,
            last_short_metric_text: SmolStr::new_static("50.0%"),
            last_long_metric_text: SmolStr::new_static("50.0%"),
            last_dominance_rect: LogicalRect::ZERO,
            dominance_initialized: false,
            dominance_short_w: 0.0,
            dominance_long_x: 0.0,
            dominance_long_w: 0.0,
            active_popup: None,
            actions,
        }
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.extend(self.actions.borrow_mut().drain(..));
    }

    pub fn clear_actions(&self) {
        self.actions.borrow_mut().clear();
    }

    pub const fn header_slot_node(&self) -> NodeId {
        self.header_slot
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn filter_bar_node(&self) -> NodeId {
        self.filter_bar
    }

    pub const fn mode_segmented_node(&self) -> NodeId {
        self.mode_seg.root()
    }

    pub const fn filter_btn_node(&self) -> NodeId {
        self.filter_btn
    }

    pub const fn filter_count_node(&self) -> NodeId {
        self.filter_count_label
    }

    pub fn filter_popover_root_node(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { handle, kind })
                if matches!(kind.as_ref(), ActivePopoverKind::FilterPanel(_)) =>
            {
                Some(handle.panel())
            }
            _ => None,
        }
    }

    pub fn filter_popover_venue_select(&self) -> Option<MultiSelectHandle> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.venue_select.clone()),
                ActivePopoverKind::AudioMenu { .. } => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_notional_select(&self) -> Option<SelectHandle> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.notional_select.clone()),
                ActivePopoverKind::AudioMenu { .. } => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_reset_btn(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.reset_btn.root()),
                ActivePopoverKind::AudioMenu { .. } => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_select_symbols_btn(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.select_symbols_btn.root()),
                ActivePopoverKind::AudioMenu { .. } => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_symbol_empty_node(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.symbol_empty_label),
                ActivePopoverKind::AudioMenu { .. } => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_chip_nodes(&self) -> Option<[NodeId; 2]> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => {
                    Some([panel.chip_slots[0].root, panel.chip_slots[1].root])
                }
                ActivePopoverKind::AudioMenu { .. } => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_chip_remove_nodes(&self) -> Option<[NodeId; 2]> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some([
                    panel.chip_slots[0].remove_btn,
                    panel.chip_slots[1].remove_btn,
                ]),
                ActivePopoverKind::AudioMenu { .. } => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_overflow_node(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.overflow_badge.root),
                ActivePopoverKind::AudioMenu { .. } => None,
            },
            _ => None,
        }
    }

    pub const fn summary_bar_node(&self) -> NodeId {
        self.summary_bar
    }

    pub const fn window_btn_node(&self) -> NodeId {
        self.window_btn
    }

    pub fn audio_btn_node(&self) -> NodeId {
        self.audio_btn.button()
    }

    pub fn audio_icon_node(&self) -> NodeId {
        self.audio_btn.icon_node()
    }

    pub const fn dominance_bars(&self) -> (NodeId, NodeId) {
        (self.dominance_short_bar, self.dominance_long_bar)
    }

    pub const fn summary_metric_nodes(&self) -> (NodeId, NodeId) {
        (self.short_metric_node, self.long_metric_node)
    }

    pub const fn single_header_nodes(&self) -> (NodeId, NodeId, NodeId, NodeId, NodeId) {
        (
            self.single_header_instrument,
            self.single_header_price,
            self.single_header_qty,
            self.single_header_notional,
            self.single_header_time,
        )
    }

    pub const fn split_header_nodes(&self, is_short: bool) -> (NodeId, NodeId, NodeId, NodeId) {
        if is_short {
            (
                self.split_short_header_instrument,
                self.split_short_header_price,
                self.split_short_header_notional,
                self.split_short_header_time,
            )
        } else {
            (
                self.split_long_header_instrument,
                self.split_long_header_price,
                self.split_long_header_notional,
                self.split_long_header_time,
            )
        }
    }

    pub const fn width_tier(&self) -> UnifiedWidthTier {
        self.width_tier
    }

    pub const fn split_show_time(&self) -> bool {
        self.split_show_time
    }

    pub fn mode_button_node(&self, mode: LiquidationsDisplayMode) -> NodeId {
        let buttons = self.mode_seg.buttons();
        buttons[mode_index(mode).min(buttons.len().saturating_sub(1))]
    }

    pub fn mode_glyph_node(&self, mode: LiquidationsDisplayMode) -> NodeId {
        self.mode_glyphs[mode_index(mode)].node()
    }

    pub fn lane_hover_overlay_nodes(&self, lane: StreamLane) -> (NodeId, NodeId) {
        let pair = self.pool(lane).hover;
        (pair.row_veil, pair.edge_line)
    }

    pub fn lane_hover_slot(&self, lane: StreamLane) -> Option<usize> {
        self.pool(lane).hover_slot
    }

    pub fn lane_slot(&self, lane: StreamLane) -> NodeId {
        self.pool(lane).slot
    }

    pub fn lane_jump_pill(&self, lane: StreamLane) -> NodeId {
        self.pool(lane).jump_pill.button
    }

    pub fn lane_scrollbar(&self, lane: StreamLane) -> &OverlayScrollbarHandle {
        &self.pool(lane).scrollbar
    }

    pub fn lane_row_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.pool(lane).rows.get(slot).map(|r| r.row_node)
    }

    pub fn lane_row_venue_icon(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.pool(lane).rows.get(slot).map(|r| r.venue_icon)
    }

    pub fn lane_row_cells(
        &self,
        lane: StreamLane,
        slot: usize,
    ) -> Option<(NodeId, NodeId, NodeId, NodeId, NodeId)> {
        self.pool(lane).rows.get(slot).map(|r| {
            (
                r.symbol_node,
                r.price_node,
                r.qty_node,
                r.notional_node,
                r.time_node,
            )
        })
    }

    pub fn lane_flash_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.pool(lane).rows.get(slot).map(|r| r.flash_bar)
    }

    pub fn lane_volume_bar_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.pool(lane).rows.get(slot).map(|r| r.volume_bar)
    }

    pub fn lane_tier_accent_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.pool(lane).rows.get(slot).map(|r| r.tier_accent)
    }

    pub fn active_popup_root(&self) -> Option<NodeId> {
        self.active_popup.as_ref().map(|p| match p {
            ActivePopupDom::Popover { handle, .. } => handle.panel(),
            ActivePopupDom::Menu { handle } => handle.panel(),
        })
    }

    fn pool(&self, lane: StreamLane) -> &StreamPool {
        match lane {
            StreamLane::Primary => &self.primary,
            StreamLane::SplitShort => &self.split_short,
            StreamLane::SplitLong => &self.split_long,
        }
    }

    fn pool_mut(&mut self, lane: StreamLane) -> &mut StreamPool {
        match lane {
            StreamLane::Primary => &mut self.primary,
            StreamLane::SplitShort => &mut self.split_short,
            StreamLane::SplitLong => &mut self.split_long,
        }
    }

    pub fn set_display_mode(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        mode: LiquidationsDisplayMode,
    ) {
        if self.active_mode == mode {
            return;
        }
        let prev_idx = mode_index(self.active_mode);
        let next_idx = mode_index(mode);
        let was_split = self.active_mode.is_split();
        let now_split = mode.is_split();
        self.active_mode = mode;
        if was_split != now_split {
            let _ = window
                .set_layout_style(self.single_header_row, single_header_row_layout(!now_split));
            let _ =
                window.set_layout_style(self.split_header_row, split_header_row_layout(now_split));
            let _ = window.set_layout_style(self.primary.slot, stream_slot_layout(!now_split));
            let _ =
                window.set_layout_style(self.split_container, split_container_layout(now_split));
            self.primary.shown = !now_split;
            self.split_short.shown = now_split;
            self.split_long.shown = now_split;
            if now_split {
                clear_stream_pool(window, theme, &mut self.primary);
            } else {
                clear_stream_pool(window, theme, &mut self.split_short);
                clear_stream_pool(window, theme, &mut self.split_long);
            }
        }
        if self.mode_seg.set_selected(window, next_idx, theme) {
            self.mode_glyphs[prev_idx].sync(window, theme, false);
            self.mode_glyphs[next_idx].sync(window, theme, true);
        }
    }

    pub fn sync_audio_button(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        _lang: &LanguageState,
        enabled: bool,
    ) {
        if self.audio_enabled == enabled {
            return;
        }
        self.audio_enabled = enabled;
        self.audio_btn.set_icon(
            window,
            if enabled {
                IconName::VolumeOn
            } else {
                IconName::VolumeOff
            },
            theme,
        );
        window.set_a11y_toggled(
            self.audio_btn.button(),
            Some(if enabled {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            }),
        );
    }

    pub fn sync_responsive_layout(&mut self, window: &mut Window, _theme: &Theme) -> bool {
        let w = window.node_screen_rect(self.body_root).size.width.value();
        let eff_w = if w > 1.0 {
            w
        } else {
            window.viewport().width.value()
        };
        let next_tier = UnifiedWidthTier::from_width(eff_w);
        let next_split_time = eff_w >= SPLIT_TIME_BREAKPOINT_PX;
        let next_summary_usd = eff_w >= SUMMARY_USD_BREAKPOINT_PX;

        let mut changed = false;
        if next_tier != self.width_tier {
            self.width_tier = next_tier;
            self.primary.width_tier = next_tier;
            let _ = window.set_layout_style(
                self.single_header_price,
                unified_price_col_layout(next_tier),
            );
            let _ =
                window.set_layout_style(self.single_header_qty, unified_qty_col_layout(next_tier));
            window.set_a11y_hidden(self.single_header_qty, !next_tier.shows_qty());
            let _ = window.set_layout_style(
                self.single_header_notional,
                unified_notional_col_layout(next_tier),
            );
            let _ = window
                .set_layout_style(self.single_header_time, unified_time_col_layout(next_tier));
            for slot in &self.primary.rows {
                let _ =
                    window.set_layout_style(slot.price_node, unified_price_col_layout(next_tier));
                let _ = window.set_layout_style(slot.qty_node, unified_qty_col_layout(next_tier));
                let _ = window
                    .set_layout_style(slot.notional_node, unified_notional_col_layout(next_tier));
                let _ = window.set_layout_style(slot.time_node, unified_time_col_layout(next_tier));
            }
            changed = true;
        }

        if next_split_time != self.split_show_time {
            self.split_show_time = next_split_time;
            self.split_short.split_show_time = next_split_time;
            self.split_long.split_show_time = next_split_time;
            let lay = split_time_col_layout(next_split_time);
            let _ = window.set_layout_style(self.split_short_header_time, lay.clone());
            let _ = window.set_layout_style(self.split_long_header_time, lay.clone());
            for slot in &self.split_short.rows {
                let _ = window.set_layout_style(slot.time_node, lay.clone());
            }
            for slot in &self.split_long.rows {
                let _ = window.set_layout_style(slot.time_node, lay.clone());
            }
            changed = true;
        }

        if next_summary_usd != self.summary_show_usd {
            self.summary_show_usd = next_summary_usd;
            let lay = summary_metric_layout(next_summary_usd);
            let _ = window.set_layout_style(self.short_metric_node, lay.clone());
            let _ = window.set_layout_style(self.long_metric_node, lay);
            changed = true;
        }

        changed
    }

    pub fn sync_filter_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &LiquidationsConfig,
        force: bool,
    ) {
        let count = config.active_filter_count();
        if !force && self.last_filter_count == count {
            return;
        }
        let was_active = self.last_filter_count > 0;
        let is_active = count > 0;
        self.last_filter_count = count;
        if force || was_active != is_active {
            apply_filter_button_style(window, theme, self.filter_btn, is_active);
            let icon_fg = if is_active {
                theme.palette.accent
            } else {
                theme.palette.text_secondary
            };
            Icon::new(IconName::Filter)
                .size(IconSize::Xs.px())
                .color(icon_fg)
                .update_node(window, self.filter_icon, icon_fg);
            let lay = if is_active {
                LayoutStyle::default().flex_shrink(0.0)
            } else {
                LayoutStyle::default().display_none()
            };
            let _ = window.set_layout_style(self.filter_count_label, lay);
        }
        let count_txt = if is_active {
            format_smolstr!("{count}")
        } else {
            SmolStr::new_static("")
        };
        window.set_text_content_paint_only(
            self.filter_count_label,
            TextContent::styled(count_txt, filter_count_text_style(theme)),
        );
        let tip = filter_button_a11y_text(lang, count);
        window.set_a11y(self.filter_btn, accesskit::Role::Button, tip.clone(), None);
        window.set_tooltip(self.filter_btn, Some(tip));
    }

    pub fn sync_empty_notice(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        message: Option<SmolStr>,
        force: bool,
    ) {
        let visible = message.is_some();
        let next_text = message.unwrap_or_else(|| SmolStr::new_static(""));
        if force || self.empty_notice_visible != visible {
            self.empty_notice_visible = visible;
            let _ = window.set_visual_style(
                self.empty_notice_wrap,
                VisualStyle::default().with_opacity(if visible { 1.0 } else { 0.0 }),
            );
            window.set_a11y_hidden(self.empty_notice_wrap, !visible);
        }
        if force || self.last_empty_notice != next_text {
            self.last_empty_notice = next_text.clone();
            window.set_text_content_paint_only(
                self.empty_notice_text,
                TextContent::styled(
                    next_text,
                    micro_text_style(theme, theme.palette.text_muted, TextAlign::Center),
                ),
            );
        }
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
        let est_body =
            (viewport.height.value() - pane_header - fixed_body_chrome_px(theme) - banner_pad)
                .max(eff_row_h);
        ((est_body / eff_row_h).floor() as usize).max(1)
    }

    pub fn geometry_changed(&self, window: &Window, theme: &Theme) -> bool {
        let logical_h = logical_row_height(theme);
        let eff_row_h = effective_row_height(window, theme);
        let inset = row_inset_logical(window);
        let dom_rect = window.node_screen_rect(self.dominance_track);
        let active_changed = if self.active_mode.is_split() {
            pool_geometry_changed(window, &self.split_short, logical_h, eff_row_h, inset)
                || pool_geometry_changed(window, &self.split_long, logical_h, eff_row_h, inset)
        } else {
            pool_geometry_changed(window, &self.primary, logical_h, eff_row_h, inset)
        };
        active_changed || !rects_close(dom_rect, self.last_dominance_rect)
    }

    pub fn sync_lane(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &LiquidationsEngine,
        params: SyncLaneParams,
        flash: &mut LiquidationsFlashTracker,
        candidates: &[FlashCandidate],
    ) {
        let rows = match params.lane {
            StreamLane::Primary => engine.rows_for_filter(self.active_mode.side_filter()),
            StreamLane::SplitShort => engine.short_rows(),
            StreamLane::SplitLong => engine.long_rows(),
        };
        let theme = ui.theme.clone();
        let now_s = ui.window.clock_s();
        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();
        let impact_filter = match params.lane {
            StreamLane::Primary => self
                .active_mode
                .side_filter()
                .map(|s| matches!(s, PositionSide::Short)),
            StreamLane::SplitShort => Some(true),
            StreamLane::SplitLong => Some(false),
        };
        let width_tier = self.width_tier;
        let split_show_time = self.split_show_time;
        let pool = self.pool_mut(params.lane);
        pool.width_tier = width_tier;
        pool.split_show_time = split_show_time;
        let flash_flags = FlashReconcileFlags {
            now_s,
            allow_trigger: params.allow_flash && params.scroll_offset == 0,
            reduce_motion,
            impact_filter,
        };
        let ctx = PoolSyncContext {
            theme: &theme,
            lang,
            engine,
            params,
            flash_flags,
            candidates,
        };
        sync_stream_pool(ui, pool, rows, flash, ctx);
    }

    pub fn sync_summary_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        summary: WindowSummary,
        snap: bool,
        force: bool,
    ) {
        let short_pct = format_ratio_percent(summary.short_ratio);
        let long_pct = format_ratio_percent(summary.long_ratio);
        let (short_text, long_text) = if self.summary_show_usd {
            let s_usd = format_usd_notional_compact(summary.short_usd);
            let l_usd = format_usd_notional_compact(summary.long_usd);
            (
                format_smolstr!("{s_usd} {short_pct}"),
                format_smolstr!("{long_pct} {l_usd}"),
            )
        } else {
            (short_pct.clone(), long_pct.clone())
        };

        let text_changed = force
            || self.last_short_metric_text != short_text
            || self.last_long_metric_text != long_text;
        if force || self.last_short_metric_text != short_text {
            self.last_short_metric_text = short_text.clone();
            window.set_text_content_paint_only(
                self.short_metric_node,
                TextContent::styled(
                    short_text,
                    summary_text_style(theme, theme.market_color(true), TextAlign::Start),
                ),
            );
        }
        if force || self.last_long_metric_text != long_text {
            self.last_long_metric_text = long_text.clone();
            window.set_text_content_paint_only(
                self.long_metric_node,
                TextContent::styled(
                    long_text,
                    summary_text_style(theme, theme.market_color(false), TextAlign::End),
                ),
            );
        }
        if text_changed {
            window.set_a11y(
                self.summary_bar,
                accesskit::Role::Meter,
                lang.text("widget.liquidations.dominance_meter"),
                Some(format_smolstr!("{short_pct} / {long_pct}")),
            );
        }

        let track_rect = window.node_screen_rect(self.dominance_track);
        let rect_changed = !rects_close(track_rect, self.last_dominance_rect);
        self.last_dominance_rect = track_rect;
        let tw = track_rect.size.width.value();
        let th = track_rect.size.height.value();
        if tw <= 1.0 || th <= 1.0 {
            window.set_motion_scalar(self.dominance_short_bar, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.dominance_long_bar, PropertyKind::Opacity, 0.0);
            self.dominance_initialized = false;
            return;
        }

        let r = summary.short_ratio.clamp(0.0, 1.0);
        let gap = if r > 0.002 && r < 0.998 && tw > 4.0 {
            DOMINANCE_GAP_PX
        } else {
            0.0
        };
        let avail = (tw - gap).max(0.0);
        let short_w = avail * r;
        let long_w = (avail - short_w).max(0.0);
        let tx = track_rect.origin.x.value();
        let ty = track_rect.origin.y.value();
        let long_x = tx + short_w + gap;

        window.set_motion_scalar(self.dominance_short_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.dominance_short_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.dominance_long_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.dominance_long_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.dominance_short_bar, PropertyKind::Opacity, 1.0);
        window.set_motion_scalar(self.dominance_long_bar, PropertyKind::Opacity, 1.0);

        if snap || rect_changed || !self.dominance_initialized {
            window.set_motion_scalar(self.dominance_short_bar, PropertyKind::RectX, tx);
            window.set_motion_scalar(self.dominance_short_bar, PropertyKind::RectW, short_w);
            window.set_motion_scalar(self.dominance_long_bar, PropertyKind::RectX, long_x);
            window.set_motion_scalar(self.dominance_long_bar, PropertyKind::RectW, long_w);
            self.dominance_initialized = true;
            self.dominance_short_w = short_w;
            self.dominance_long_x = long_x;
            self.dominance_long_w = long_w;
        } else if (self.dominance_short_w - short_w).abs() > 0.2
            || (self.dominance_long_x - long_x).abs() > 0.2
            || (self.dominance_long_w - long_w).abs() > 0.2
        {
            let curve = pixel_spring(DOMINANCE_SPRING_STIFFNESS);
            window.set_motion_scalar(self.dominance_short_bar, PropertyKind::RectX, tx);
            window.animate_scalar(
                Some(self.dominance_short_bar),
                PropertyKind::RectW,
                self.dominance_short_w,
                short_w,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.dominance_long_bar),
                PropertyKind::RectX,
                self.dominance_long_x,
                long_x,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.dominance_long_bar),
                PropertyKind::RectW,
                self.dominance_long_w,
                long_w,
                curve,
                0.0,
            );
            self.dominance_short_w = short_w;
            self.dominance_long_x = long_x;
            self.dominance_long_w = long_w;
        }
    }

    pub fn clear_content(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        clear_stream_pool(window, theme, &mut self.primary);
        clear_stream_pool(window, theme, &mut self.split_short);
        clear_stream_pool(window, theme, &mut self.split_long);
        self.sync_summary_bar(
            window,
            theme,
            lang,
            WindowSummary::from_totals(0.0, 0.0),
            true,
            true,
        );
    }

    pub fn hit_test_row(
        &self,
        window: &Window,
        theme: &Theme,
        lane: StreamLane,
        position: LogicalPoint,
        scroll_offset: usize,
        rows: &VecDeque<RawOrder>,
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
                order_id: row.id,
            },
            row_rect,
        ))
    }

    pub fn sync_hover_overlays(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        target: Option<(HoverTarget, PositionSide)>,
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
            &mut self.split_short,
            target,
            eff_row_h,
            hairline,
        );
        sync_lane_hover_overlay(
            window,
            theme,
            &mut self.split_long,
            target,
            eff_row_h,
            hairline,
        );
    }

    pub fn sync_context_menu_highlight(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        target: Option<(StreamLane, u64)>,
    ) {
        let found = target.and_then(|(lane, order_id)| {
            let pool = self.pool(lane);
            if !pool.shown || pool.visible_count == 0 {
                return None;
            }
            pool.rows
                .iter()
                .take(pool.visible_count)
                .enumerate()
                .find_map(|(visible_slot, slot)| {
                    if slot.bound_id == Some(order_id) {
                        let side = slot.last_side.unwrap_or(PositionSide::Short);
                        Some((
                            HoverTarget {
                                lane,
                                index: visible_slot,
                                visible_slot,
                                order_id,
                            },
                            side,
                        ))
                    } else {
                        None
                    }
                })
        });
        self.sync_hover_overlays(window, theme, found);
    }

    pub fn is_filter_popup_open(&self) -> bool {
        matches!(
            &self.active_popup,
            Some(ActivePopupDom::Popover { kind, .. })
                if matches!(kind.as_ref(), ActivePopoverKind::FilterPanel(_))
        )
    }

    pub fn is_audio_popup_open(&self) -> bool {
        matches!(
            &self.active_popup,
            Some(ActivePopupDom::Popover { kind, .. })
                if matches!(kind.as_ref(), ActivePopoverKind::AudioMenu { .. })
        )
    }

    pub fn is_context_menu_popup_open(&self) -> bool {
        matches!(self.active_popup, Some(ActivePopupDom::Menu { .. }))
    }

    pub fn open_filter_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &LiquidationsConfig,
        available_venues: &[VenueId],
        is_symbol_offline: impl Fn(&str) -> bool,
    ) {
        self.close_popup(ui.window);
        let popover_venues = compute_popover_venues(available_venues, &config.selected_venues);
        let venues_shared = Rc::new(RefCell::new(popover_venues.clone()));
        let venues_for_cb = Rc::clone(&venues_shared);
        let venue_options: Vec<SelectOption> = popover_venues
            .iter()
            .map(|&v| {
                SelectOption::new(v.as_str(), venue_display_name(v, lang)).icon(venue_brand_icon(v))
            })
            .collect();
        let selected_venue_idx = selected_venue_indices(&popover_venues, &config.selected_venues);

        let notional_all = lang.text("widget.liquidations.filter_all");
        let notional_options: Vec<SelectOption> = MinNotionalFilter::ALL
            .iter()
            .map(|&opt| {
                let label = opt
                    .compact_threshold_label()
                    .map(SmolStr::new_static)
                    .unwrap_or_else(|| notional_all.clone());
                SelectOption::new(label.clone(), label)
            })
            .collect();
        let notional_selected = MinNotionalFilter::ALL
            .iter()
            .position(|&opt| opt == config.min_notional);

        let actions = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let children_for_dismiss: Rc<RefCell<Option<(MultiSelectHandle, SelectHandle)>>> =
            Rc::new(RefCell::new(None));
        let children_for_build = Rc::clone(&children_for_dismiss);
        let captured = Rc::new(RefCell::new(None));
        let captured_out = Rc::clone(&captured);

        let title_text = lang.text("widget.liquidations.filter_button");
        let reset_text = lang.text("widget.liquidations.filter_reset_all");
        let venue_row_label = lang.text("widget.liquidations.filter_venue_label");
        let venue_all_text = lang.text("widget.liquidations.filter_venue_all");
        let notional_row_label = lang.text("widget.liquidations.filter_notional_label");
        let sym_count = config.selected_symbols.len();
        let sym_hdr_text = symbol_section_title(lang, sym_count);
        let sym_select_text = lang.text("widget.liquidations.filter_symbol_select");
        let sym_empty_text = lang.text("widget.liquidations.filter_symbol_all");
        let remove_a11y = lang.text("widget.liquidations.symbol_picker_clear");
        let a11y_label = title_text.clone();
        let active_count = config.active_filter_count();

        let chip_init: [(Option<SmolStr>, bool); 2] = [
            config
                .selected_symbols
                .first()
                .map(|s| (Some(s.clone()), is_symbol_offline(s.as_str())))
                .unwrap_or((None, false)),
            config
                .selected_symbols
                .get(1)
                .map(|s| (Some(s.clone()), is_symbol_offline(s.as_str())))
                .unwrap_or((None, false)),
        ];
        let extra_count = sym_count.saturating_sub(2);
        let empty_visible = sym_count == 0;
        let sm_gap = ui.theme.spacing.sm;
        let xs_gap = ui.theme.spacing.xs;

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(6.0)
            .width(px(FILTER_POPOVER_WIDTH_PX))
            .padding(LogicalEdges::all(sm_gap))
            .a11y_label(a11y_label)
            .open_anchored(
                ui,
                self.filter_btn,
                move |c, root| {
                    let theme = c.theme.clone();
                    let p = theme.palette;
                    let sp = theme.spacing;

                    let header_row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.xs, px(0.0)),
                        VisualStyle::default(),
                    );
                    let mut hdr_ts = theme.text_style(TextRole::SectionTitle, p.text_primary);
                    (hdr_ts.wrap, hdr_ts.overflow, hdr_ts.max_lines) =
                        (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
                    let _ = c.mount_text_styled(
                        header_row,
                        title_text,
                        hdr_ts,
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );
                    let q_reset = Rc::clone(&actions);
                    let reset_btn = Button::new(reset_text)
                        .tone(ButtonTone::Ghost)
                        .size(ControlSize::Xs)
                        .disabled(active_count == 0)
                        .mount_with(c, header_row, move || {
                            q_reset.borrow_mut().push(ViewAction::ResetAllFilters);
                        });

                    let venue_row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.sm, px(0.0)),
                        VisualStyle::default(),
                    );
                    let mut lbl_ts = theme.text_style(TextRole::ControlLabel, p.text_secondary);
                    (lbl_ts.wrap, lbl_ts.overflow, lbl_ts.max_lines) =
                        (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
                    let _ = c.mount_text_styled(
                        venue_row,
                        venue_row_label,
                        lbl_ts.clone(),
                        LayoutStyle::default()
                            .width(px(FILTER_LABEL_WIDTH_PX))
                            .flex_shrink(0.0)
                            .overflow_hidden(),
                    );
                    let q_venues = Rc::clone(&actions);
                    let venue_select = MultiSelect::new(venue_options, selected_venue_idx)
                        .size(ControlSize::Sm)
                        .width(px(FILTER_CONTROL_WIDTH_PX))
                        .clearable(true)
                        .placeholder(venue_all_text)
                        .mount_with(c, venue_row, move |indices| {
                            let guard = venues_for_cb.borrow();
                            let next: Vec<VenueId> = indices
                                .iter()
                                .filter_map(|&i| guard.get(i).copied())
                                .collect();
                            q_venues
                                .borrow_mut()
                                .push(ViewAction::SetSelectedVenues(next));
                        });

                    let notional_row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.sm, px(0.0)),
                        VisualStyle::default(),
                    );
                    let _ = c.mount_text_styled(
                        notional_row,
                        notional_row_label,
                        lbl_ts.clone(),
                        LayoutStyle::default()
                            .width(px(FILTER_LABEL_WIDTH_PX))
                            .flex_shrink(0.0)
                            .overflow_hidden(),
                    );
                    let q_notional = Rc::clone(&actions);
                    let notional_select = Select::new(notional_options, notional_selected)
                        .size(ControlSize::Sm)
                        .width(px(FILTER_CONTROL_WIDTH_PX))
                        .mount_with(c, notional_row, move |idx| {
                            if let Some(&opt) = MinNotionalFilter::ALL.get(idx) {
                                q_notional
                                    .borrow_mut()
                                    .push(ViewAction::SelectMinNotional(opt));
                            }
                        });

                    let _ = Separator::horizontal().mount(c, root);

                    let sym_section = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .column()
                            .width_percent(1.0)
                            .gap(px(0.0), xs_gap),
                        VisualStyle::default(),
                    );
                    let sym_hdr_row = c.mount_box(
                        sym_section,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.xs, px(0.0)),
                        VisualStyle::default(),
                    );
                    let mut sym_hdr_ts = lbl_ts.tabular();
                    (sym_hdr_ts.wrap, sym_hdr_ts.overflow, sym_hdr_ts.max_lines) =
                        (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
                    let symbol_section_label = c.mount_text_styled(
                        sym_hdr_row,
                        sym_hdr_text,
                        sym_hdr_ts,
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );
                    let q_picker = Rc::clone(&actions);
                    let select_symbols_btn = Button::new(sym_select_text)
                        .tone(ButtonTone::Ghost)
                        .size(ControlSize::Xs)
                        .trailing_icon(IconName::ChevronRight)
                        .mount_with(c, sym_hdr_row, move || {
                            q_picker.borrow_mut().push(ViewAction::OpenSymbolPicker);
                        });

                    let sym_body_row = c.mount_box(
                        sym_section,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .min_height(px(22.0))
                            .align_center()
                            .gap(sp.xs, px(0.0))
                            .overflow_hidden(),
                        VisualStyle::default(),
                    );
                    let mut empty_ts = theme.text_style(TextRole::Meta, p.text_muted);
                    (empty_ts.wrap, empty_ts.overflow, empty_ts.max_lines) =
                        (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
                    let symbol_empty_label = c.mount_text_styled(
                        sym_body_row,
                        sym_empty_text,
                        empty_ts,
                        symbol_empty_layout(empty_visible),
                    );

                    let slot0 = mount_symbol_chip_slot(
                        c,
                        sym_body_row,
                        chip_init[0].0.as_ref(),
                        chip_init[0].1,
                        remove_a11y.clone(),
                        Rc::clone(&actions),
                    );
                    let slot1 = mount_symbol_chip_slot(
                        c,
                        sym_body_row,
                        chip_init[1].0.as_ref(),
                        chip_init[1].1,
                        remove_a11y,
                        Rc::clone(&actions),
                    );
                    let overflow_badge =
                        mount_symbol_overflow_badge(c, sym_body_row, extra_count, actions);

                    *children_for_build.borrow_mut() =
                        Some((venue_select.clone(), notional_select.clone()));
                    *captured_out.borrow_mut() = Some((
                        reset_btn,
                        venue_select,
                        notional_select,
                        symbol_section_label,
                        select_symbols_btn,
                        symbol_empty_label,
                        [slot0, slot1],
                        overflow_badge,
                    ));
                },
                Some(Box::new(move |pid, win| {
                    if let Some((mut venue_sel, mut notional_sel)) =
                        children_for_dismiss.borrow_mut().take()
                    {
                        let _ = venue_sel.close(win);
                        let _ = notional_sel.close(win);
                    }
                    q_dismiss.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );

        if let Some((
            reset_btn,
            venue_select,
            notional_select,
            symbol_section_label,
            select_symbols_btn,
            symbol_empty_label,
            chip_slots,
            overflow_badge,
        )) = captured.borrow_mut().take()
        {
            ui.window.set_a11y_expanded(self.filter_btn, Some(true));
            self.active_popup = Some(ActivePopupDom::Popover {
                handle,
                kind: Box::new(ActivePopoverKind::FilterPanel(Box::new(FilterPanelDom {
                    popover_venues,
                    venues_shared,
                    reset_btn,
                    venue_select,
                    notional_select,
                    symbol_section_label,
                    select_symbols_btn,
                    symbol_empty_label,
                    chip_slots,
                    overflow_badge,
                    last_symbol_count: sym_count,
                    last_empty_visible: empty_visible,
                }))),
            });
        }
    }

    pub fn sync_open_filter_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &LiquidationsConfig,
        available_venues: &[VenueId],
        is_symbol_offline: impl Fn(&str) -> bool,
    ) {
        let Some(ActivePopupDom::Popover { kind, .. }) = &mut self.active_popup else {
            return;
        };
        let ActivePopoverKind::FilterPanel(panel) = kind.as_mut() else {
            return;
        };
        let FilterPanelDom {
            popover_venues,
            venues_shared,
            reset_btn,
            venue_select,
            notional_select,
            symbol_section_label,
            symbol_empty_label,
            chip_slots,
            overflow_badge,
            last_symbol_count,
            last_empty_visible,
            ..
        } = panel.as_mut();

        let _ = reset_btn.set_disabled(window, config.active_filter_count() == 0, theme);

        let next_popover_venues = compute_popover_venues(available_venues, &config.selected_venues);
        let next_indices = selected_venue_indices(&next_popover_venues, &config.selected_venues);
        if *popover_venues != next_popover_venues {
            *popover_venues = next_popover_venues.clone();
            *venues_shared.borrow_mut() = next_popover_venues;
            let venue_options: Vec<SelectOption> = popover_venues
                .iter()
                .map(|&v| {
                    SelectOption::new(v.as_str(), venue_display_name(v, lang))
                        .icon(venue_brand_icon(v))
                })
                .collect();
            venue_select.set_options(window, venue_options, next_indices, theme);
        } else {
            let _ = venue_select.set_selected(window, next_indices, theme);
        }

        let notional_idx = MinNotionalFilter::ALL
            .iter()
            .position(|&opt| opt == config.min_notional);
        let _ = notional_select.set_selected(window, notional_idx, theme);

        let sym_count = config.selected_symbols.len();
        if *last_symbol_count != sym_count {
            *last_symbol_count = sym_count;
            let _ = window.set_text(*symbol_section_label, symbol_section_title(lang, sym_count));
        }

        let empty_visible = sym_count == 0;
        if *last_empty_visible != empty_visible {
            *last_empty_visible = empty_visible;
            let _ =
                window.set_layout_style(*symbol_empty_label, symbol_empty_layout(empty_visible));
        }

        for (idx, slot) in chip_slots.iter_mut().enumerate() {
            let sym = config.selected_symbols.get(idx);
            let offline = sym.is_some_and(|s| is_symbol_offline(s.as_str()));
            sync_symbol_chip_slot(window, theme, slot, sym, offline);
        }

        let extra_count = sym_count.saturating_sub(2);
        sync_symbol_overflow_badge(window, overflow_badge, extra_count);
    }

    pub fn open_audio_popup(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        enabled: bool,
        threshold: AudioMinNotional,
    ) {
        self.close_popup(ui.window);
        let actions = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let captured = Rc::new(Cell::new(None));
        let captured_out = Rc::clone(&captured);
        let toggle_text = if enabled {
            lang.text("widget.liquidations.audio_enable")
        } else {
            lang.text("widget.liquidations.audio_disable")
        };
        let threshold_hdr = lang.text("widget.liquidations.audio_threshold");
        let a11y_label = lang.text("widget.liquidations.audio_tooltip");

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(2.0)
            .margin(6.0)
            .width(px(172.0))
            .padding(LogicalEdges::all(px(4.0)))
            .a11y_label(a11y_label)
            .open_anchored(
                ui,
                self.audio_btn.button(),
                move |c, root| {
                    let theme = c.theme.clone();
                    let col = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .column()
                            .width_percent(1.0)
                            .gap(px(0.0), px(1.0)),
                        VisualStyle::default(),
                    );

                    let toggle_row = mount_popup_item_box(c, col, 24.0, toggle_text.clone());
                    let toggle_icon = Icon::new(if enabled {
                        IconName::VolumeOn
                    } else {
                        IconName::VolumeOff
                    })
                    .size(IconSize::Xs.px())
                    .color(if enabled {
                        theme.palette.accent
                    } else {
                        theme.palette.text_secondary
                    })
                    .mount(c, toggle_row);
                    c.window.set_pointer_transparent(toggle_icon, true);
                    let toggle_label = c.mount_text_styled(
                        toggle_row,
                        toggle_text,
                        popup_item_text_style(
                            &theme,
                            if enabled {
                                theme.palette.accent
                            } else {
                                theme.palette.text_primary
                            },
                        ),
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_basis(px(0.0))
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );
                    c.window.set_pointer_transparent(toggle_label, true);
                    let toggle_check = Icon::new(IconName::Check)
                        .size(IconSize::Xs.px())
                        .color(if enabled {
                            theme.palette.accent
                        } else {
                            Color::TRANSPARENT
                        })
                        .mount(c, toggle_row);
                    c.window.set_pointer_transparent(toggle_check, true);
                    let q_toggle = Rc::clone(&actions);
                    wire_click_handler(c, toggle_row, false, move || {
                        q_toggle.borrow_mut().push(ViewAction::ToggleAudioEnabled);
                    });

                    let _ = mount_divider(c, col, theme.palette.divider);

                    let hdr = c.mount_box(
                        col,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(18.0))
                            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                            .align_center()
                            .overflow_hidden(),
                        VisualStyle::default(),
                    );
                    let hdr_txt = c.mount_text_styled(
                        hdr,
                        threshold_hdr,
                        micro_text_style(&theme, theme.palette.text_muted, TextAlign::Start),
                        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
                    );
                    c.window.set_pointer_transparent(hdr_txt, true);

                    let mut threshold_nodes = [(AudioMinNotional::N50K, col); 4];
                    for (idx, &opt) in AudioMinNotional::ALL.iter().enumerate() {
                        let active = opt == threshold;
                        let lbl = SmolStr::new_static(opt.compact_label());
                        let row = mount_popup_item_box(c, col, 24.0, lbl.clone());
                        let check = Icon::new(IconName::Check)
                            .size(IconSize::Xs.px())
                            .color(if active {
                                theme.palette.accent
                            } else {
                                Color::TRANSPARENT
                            })
                            .mount(c, row);
                        c.window.set_pointer_transparent(check, true);
                        let txt = c.mount_text_styled(
                            row,
                            lbl,
                            popup_item_text_style(&theme, theme.palette.text_primary),
                            LayoutStyle::default()
                                .flex_grow(1.0)
                                .flex_basis(px(0.0))
                                .min_width(px(0.0))
                                .overflow_hidden(),
                        );
                        c.window.set_pointer_transparent(txt, true);
                        let q = Rc::clone(&actions);
                        wire_click_handler(c, row, false, move || {
                            q.borrow_mut().push(ViewAction::SelectAudioThreshold(opt));
                        });
                        threshold_nodes[idx] = (opt, check);
                    }

                    captured_out.set(Some((
                        toggle_icon,
                        toggle_label,
                        toggle_check,
                        threshold_nodes,
                    )));
                },
                Some(Box::new(move |pid, _win| {
                    q_dismiss.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );
        if let Some((toggle_icon, toggle_label, toggle_check, thresholds)) = captured.get() {
            self.active_popup = Some(ActivePopupDom::Popover {
                handle,
                kind: Box::new(ActivePopoverKind::AudioMenu {
                    toggle_icon,
                    toggle_label,
                    toggle_check,
                    thresholds,
                }),
            });
        }
    }

    pub fn sync_open_audio_popup(
        &self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        enabled: bool,
        threshold: AudioMinNotional,
    ) {
        let Some(ActivePopupDom::Popover { kind, .. }) = &self.active_popup else {
            return;
        };
        let ActivePopoverKind::AudioMenu {
            toggle_icon,
            toggle_label,
            toggle_check,
            thresholds,
        } = kind.as_ref()
        else {
            return;
        };
        let ic_col = if enabled {
            theme.palette.accent
        } else {
            theme.palette.text_secondary
        };
        Icon::new(if enabled {
            IconName::VolumeOn
        } else {
            IconName::VolumeOff
        })
        .size(IconSize::Xs.px())
        .color(ic_col)
        .update_node(window, *toggle_icon, ic_col);
        let toggle_text = if enabled {
            lang.text("widget.liquidations.audio_enable")
        } else {
            lang.text("widget.liquidations.audio_disable")
        };
        window.set_text_content_paint_only(
            *toggle_label,
            TextContent::styled(
                toggle_text,
                popup_item_text_style(
                    theme,
                    if enabled {
                        theme.palette.accent
                    } else {
                        theme.palette.text_primary
                    },
                ),
            ),
        );
        let check_col = if enabled {
            theme.palette.accent
        } else {
            Color::TRANSPARENT
        };
        Icon::new(IconName::Check)
            .size(IconSize::Xs.px())
            .color(check_col)
            .update_node(window, *toggle_check, check_col);

        for &(opt, node) in thresholds {
            let col = if opt == threshold {
                theme.palette.accent
            } else {
                Color::TRANSPARENT
            };
            Icon::new(IconName::Check)
                .size(IconSize::Xs.px())
                .color(col)
                .update_node(window, node, col);
        }
    }

    pub fn open_row_context_menu(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        params: RowContextMenuParams,
    ) {
        let RowContextMenuParams {
            position: pos,
            venue,
            unified_symbol,
            has_active_filters,
        } = params;
        self.close_popup(ui.window);
        let venue_name = venue_display_name(venue, lang);
        let mut entries = Vec::with_capacity(if has_active_filters { 5 } else { 3 });
        entries.push(MenuEntry::Item(
            MenuItem::new(
                "filter_symbol",
                t!(
                    lang.translate(),
                    "widget.liquidations.context_filter_symbol",
                    symbol = unified_symbol
                ),
            )
            .icon(IconName::Filter),
        ));
        entries.push(MenuEntry::Item(
            MenuItem::new(
                "filter_venue",
                t!(
                    lang.translate(),
                    "widget.liquidations.context_filter_venue",
                    venue = venue_name
                ),
            )
            .icon(venue_brand_icon(venue)),
        ));
        entries.push(MenuEntry::Item(
            MenuItem::new(
                "copy_symbol",
                lang.text("widget.liquidations.context_copy_symbol"),
            )
            .icon(IconName::Copy),
        ));
        if has_active_filters {
            entries.push(MenuEntry::Divider);
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "clear_filters",
                    lang.text("widget.liquidations.context_clear_filters"),
                )
                .icon(IconName::FilterOff),
            ));
        }

        let q = Rc::clone(&self.actions);
        let handle = ContextMenu::new(entries)
            .min_width(px(196.0))
            .open_at(ui, pos, move |id| {
                let action = match id.as_str() {
                    "filter_symbol" => ViewAction::ContextFilterSymbol(unified_symbol.clone()),
                    "filter_venue" => ViewAction::ContextFilterVenue(venue),
                    "copy_symbol" => ViewAction::ContextCopySymbol(unified_symbol.clone()),
                    "clear_filters" => ViewAction::ContextClearFilters,
                    _ => return,
                };
                q.borrow_mut().push(action);
            });
        self.active_popup = Some(ActivePopupDom::Menu { handle });
    }

    pub fn close_popup(&mut self, window: &mut Window) {
        if let Some(pop) = self.active_popup.take() {
            match pop {
                ActivePopupDom::Popover { handle, kind } => {
                    if let ActivePopoverKind::FilterPanel(mut panel) = *kind {
                        window.set_a11y_expanded(self.filter_btn, Some(false));
                        let _ = panel.venue_select.close(window);
                        let _ = panel.notional_select.close(window);
                    }
                    let _ = handle.dismiss(window);
                }
                ActivePopupDom::Menu { handle } => {
                    let _ = handle.close(window);
                }
            }
        }
    }

    pub fn close_popup_immediately(&mut self, window: &mut Window) {
        if let Some(pop) = self.active_popup.take() {
            match pop {
                ActivePopupDom::Popover { handle, kind } => {
                    if matches!(kind.as_ref(), ActivePopoverKind::FilterPanel(_)) {
                        window.set_a11y_expanded(self.filter_btn, Some(false));
                    }
                    let _ = window.close_overlay_immediately(handle.id());
                }
                ActivePopupDom::Menu { handle } => {
                    let _ = window.close_overlay_immediately(handle.id());
                }
            }
        }
    }

    pub fn handle_popup_dismissed(&mut self, window: &mut Window, pid: PopupId) {
        let is_filter = matches!(
            &self.active_popup,
            Some(ActivePopupDom::Popover { handle, kind })
                if handle.id() == pid && matches!(kind.as_ref(), ActivePopoverKind::FilterPanel(_))
        );
        let matches_active = matches!(
            &self.active_popup,
            Some(ActivePopupDom::Popover { handle, .. }) if handle.id() == pid
        );
        if matches_active {
            if is_filter {
                window.set_a11y_expanded(self.filter_btn, Some(false));
            }
            self.active_popup = None;
        }
    }

    pub fn sync_popup_dismissed(&mut self, window: &Window) -> bool {
        if matches!(self.active_popup, Some(ActivePopupDom::Menu { .. }))
            && !window.has_open_popups()
        {
            self.active_popup = None;
            return true;
        }
        false
    }

    pub fn apply_theme_and_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &LiquidationsConfig,
    ) {
        self.close_popup_immediately(ui.window);
        let theme = ui.theme.clone();
        let div = theme.palette.divider;
        let muted = theme.palette.text_muted;

        ui.clear_children(self.header_slot);
        let audio_btn = mount_pane_toolbar(
            ui,
            self.header_slot,
            lang,
            config.audio_enabled,
            Rc::clone(&self.actions),
        );
        self.audio_btn = audio_btn;
        self.active_mode = config.display_mode;
        self.audio_enabled = config.audio_enabled;

        ui.set_a11y(
            self.body_root,
            accesskit::Role::Grid,
            grid_a11y_label(lang),
            None,
        );
        let _ = ui
            .window
            .set_layout_style(self.filter_bar, filter_bar_layout(&theme));
        ui.set_visual_style(self.filter_bar, theme.surface_visual(SurfaceRole::FlatRow));

        ui.clear_children(self.mode_seg_slot);
        let (mode_seg, mode_glyphs) = mount_mode_segmented(
            ui,
            self.mode_seg_slot,
            lang,
            config.display_mode,
            Rc::clone(&self.actions),
        );
        self.mode_seg = mode_seg;
        self.mode_glyphs = mode_glyphs;

        ui.clear_children(self.filter_right);
        let count = config.active_filter_count();
        let (filter_btn, filter_icon, filter_count_label) =
            mount_filter_button(ui, self.filter_right, lang, count, Rc::clone(&self.actions));
        self.filter_btn = filter_btn;
        self.filter_icon = filter_icon;
        self.filter_count_label = filter_count_label;
        self.last_filter_count = count;

        ui.clear_children(self.window_select_slot);
        self.window_btn = mount_window_select(
            ui,
            self.window_select_slot,
            lang,
            config.stats_window,
            Rc::clone(&self.actions),
        );
        for d in [
            self.filter_divider,
            self.header_divider,
            self.split_header_divider,
            self.split_divider,
            self.bottom_divider,
        ] {
            ui.set_visual_style(d, VisualStyle::default().with_background(div));
        }

        ui.window.set_text_content_paint_only(
            self.single_header_instrument,
            TextContent::styled(
                lang.text("common.instrument"),
                header_text_style(&theme, muted, TextAlign::Start),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.single_header_price,
            TextContent::styled(
                lang.text("common.price"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.single_header_qty,
            TextContent::styled(
                lang.text("widget.liquidations.quantity"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.single_header_notional,
            TextContent::styled(
                lang.text("widget.liquidations.notional"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.single_header_time,
            TextContent::styled(
                lang.text("common.time"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );

        ui.window.set_text_content_paint_only(
            self.split_short_header_instrument,
            TextContent::styled(
                lang.text("widget.liquidations.shorts_stream"),
                header_text_style(&theme, theme.market_color(true), TextAlign::Start),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_short_header_price,
            TextContent::styled(
                lang.text("common.price"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_short_header_notional,
            TextContent::styled(
                lang.text("widget.liquidations.notional"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_short_header_time,
            TextContent::styled(
                lang.text("common.time"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );

        ui.window.set_text_content_paint_only(
            self.split_long_header_instrument,
            TextContent::styled(
                lang.text("widget.liquidations.longs_stream"),
                header_text_style(&theme, theme.market_color(false), TextAlign::Start),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_long_header_price,
            TextContent::styled(
                lang.text("common.price"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_long_header_notional,
            TextContent::styled(
                lang.text("widget.liquidations.notional"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_long_header_time,
            TextContent::styled(
                lang.text("common.time"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );

        ui.set_visual_style(
            self.dominance_track,
            VisualStyle::default()
                .with_background(div)
                .with_radius(theme.radius.base),
        );
        ui.set_visual_style(
            self.dominance_short_bar,
            VisualStyle::default()
                .with_background(theme.market_color(true))
                .with_radius(theme.radius.base),
        );
        ui.set_visual_style(
            self.dominance_long_bar,
            VisualStyle::default()
                .with_background(theme.market_color(false))
                .with_radius(theme.radius.base),
        );

        self.sync_filter_bar(ui.window, &theme, lang, config, true);

        let row_h = logical_row_height(&theme);
        restyle_stream_pool(ui.window, &theme, &mut self.primary, row_h);
        restyle_stream_pool(ui.window, &theme, &mut self.split_short, row_h);
        restyle_stream_pool(ui.window, &theme, &mut self.split_long, row_h);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.close_popup_immediately(window);
    }
}

const fn mode_index(mode: LiquidationsDisplayMode) -> usize {
    match mode {
        LiquidationsDisplayMode::Unified => 0,
        LiquidationsDisplayMode::Split => 1,
        LiquidationsDisplayMode::ShortsOnly => 2,
        LiquidationsDisplayMode::LongsOnly => 3,
    }
}

const fn mode_glyph_kind(mode: LiquidationsDisplayMode) -> MarketModeGlyphKind {
    match mode {
        LiquidationsDisplayMode::Unified => MarketModeGlyphKind::StreamUnified,
        LiquidationsDisplayMode::Split => MarketModeGlyphKind::StreamSplit,
        LiquidationsDisplayMode::ShortsOnly => MarketModeGlyphKind::UpOnly,
        LiquidationsDisplayMode::LongsOnly => MarketModeGlyphKind::DownOnly,
    }
}

fn make_audio_button_spec(lang: &LanguageState, enabled: bool) -> IconButton {
    let icon = if enabled {
        IconName::VolumeOn
    } else {
        IconName::VolumeOff
    };
    let tip = lang.text("widget.liquidations.audio_tooltip");
    IconButton::new(icon, tip.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .active(false)
        .tooltip(tip)
}

fn mount_pane_toolbar(
    ui: &mut UiContext<'_>,
    header_slot: NodeId,
    lang: &LanguageState,
    audio_enabled: bool,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> IconButtonHandle {
    let handle =
        make_audio_button_spec(lang, audio_enabled).mount_with(ui, header_slot, move || {
            actions.borrow_mut().push(ViewAction::ToggleAudioMenu);
        });
    ui.set_a11y_toggled(
        handle.button(),
        Some(if audio_enabled {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        }),
    );
    handle
}

const fn mode_from_index(idx: usize) -> LiquidationsDisplayMode {
    match idx {
        1 => LiquidationsDisplayMode::Split,
        2 => LiquidationsDisplayMode::ShortsOnly,
        3 => LiquidationsDisplayMode::LongsOnly,
        _ => LiquidationsDisplayMode::Unified,
    }
}

fn mount_mode_segmented(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active_mode: LiquidationsDisplayMode,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> (SegmentedControlHandle, [MarketModeGlyphHandle; 4]) {
    let options: Vec<SegmentedOption> = LiquidationsDisplayMode::ALL
        .iter()
        .map(|&mode| {
            let label = lang.text(mode.label_key());
            SegmentedOption::new(mode.label_key(), label.clone()).tooltip(label)
        })
        .collect();
    let (handle, glyphs_vec) = SegmentedControl::new(options, mode_index(active_mode))
        .size(ControlSize::Xs)
        .a11y_label(lang.text("widget.liquidations.mode_unified"))
        .mount_custom_with(
            ui,
            parent,
            |ui, btn, idx, active| {
                MarketModeGlyph::new(mode_glyph_kind(mode_from_index(idx)))
                    .active(active)
                    .mount(ui, btn)
            },
            move |idx| {
                actions
                    .borrow_mut()
                    .push(ViewAction::SelectDisplayMode(mode_from_index(idx)));
            },
        );
    let glyphs = [glyphs_vec[0], glyphs_vec[1], glyphs_vec[2], glyphs_vec[3]];
    (handle, glyphs)
}

fn compute_popover_venues(available: &[VenueId], selected: &[VenueId]) -> Vec<VenueId> {
    let mut out = Vec::with_capacity(available.len() + selected.len());
    out.extend_from_slice(available);
    out.extend_from_slice(selected);
    out.sort_unstable();
    out.dedup();
    out
}

fn selected_venue_indices(popover_venues: &[VenueId], selected_venues: &[VenueId]) -> Vec<usize> {
    selected_venues
        .iter()
        .filter_map(|v| popover_venues.binary_search(v).ok())
        .collect()
}

fn filter_button_a11y_text(lang: &LanguageState, count: usize) -> SmolStr {
    if count > 0 {
        t!(
            lang.translate(),
            "widget.liquidations.filter_button_count",
            count = count
        )
    } else {
        lang.text("widget.liquidations.filter_button")
    }
}

fn filter_count_text_style(theme: &Theme) -> TextStyle {
    let mut ts = theme
        .text_style(TextRole::CompactLabel, theme.palette.accent)
        .tabular();
    ts.wrap = TextWrap::NoWrap;
    ts.max_lines = Some(1);
    ts
}

fn apply_filter_button_style(window: &mut Window, theme: &Theme, btn: NodeId, active: bool) {
    let p = theme.palette;
    let m = theme.motion;
    let (bg, hover_bg, press_bg) = if active {
        (p.accent_soft, p.accent_soft_hover, p.accent_soft_press)
    } else {
        (p.control, p.control_hover, p.control_press)
    };
    let vis = VisualStyle::default()
        .with_background(bg)
        .with_radius(theme.radius.base);
    let _ = window.set_visual_style(btn, vis);
    let st = NodeStateStyle::default()
        .with_rest(StateStyleTarget {
            fill: Some(bg),
            ..Default::default()
        })
        .with_hover(StateStyleTarget {
            fill: Some(hover_bg),
            ..Default::default()
        })
        .with_pressed(StateStyleTarget {
            fill: Some(press_bg),
            ..Default::default()
        })
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s);
    window.set_state_style(btn, st);
}

fn mount_filter_button(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    count: usize,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> (NodeId, NodeId, NodeId) {
    let theme = ui.theme.clone();
    let p = theme.palette;
    let control_h = filter_control_height(&theme);
    let active = count > 0;
    let tip = filter_button_a11y_text(lang, count);

    let btn = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(control_h))
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(theme.spacing.sm, px(0.0)))
            .align_center()
            .justify_center()
            .gap(theme.spacing.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_radius(theme.radius.base),
    );
    apply_filter_button_style(ui.window, &theme, btn, active);
    ui.set_a11y(btn, accesskit::Role::Button, tip.clone(), None);
    ui.set_a11y_expanded(btn, Some(false));
    ui.set_tooltip(btn, tip);
    ui.set_focusable(btn, FocusPolicy::TabStop);
    ui.set_cursor(btn, Cursor::Pointer);
    wire_click_handler(ui, btn, false, move || {
        actions.borrow_mut().push(ViewAction::ToggleFilterPopover);
    });

    let icon_fg = if active { p.accent } else { p.text_secondary };
    let icon = Icon::new(IconName::Filter)
        .size(IconSize::Xs.px())
        .color(icon_fg)
        .mount(ui, btn);
    ui.window.set_pointer_transparent(icon, true);
    ui.set_a11y_hidden(icon, true);

    let count_text = if active {
        format_smolstr!("{count}")
    } else {
        SmolStr::new_static("")
    };
    let count_layout = if active {
        LayoutStyle::default().flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    };
    let count_label = ui.mount_text_styled(
        btn,
        count_text,
        filter_count_text_style(&theme),
        count_layout,
    );
    ui.window.set_pointer_transparent(count_label, true);
    ui.set_a11y_hidden(count_label, true);

    (btn, icon, count_label)
}

fn symbol_section_title(lang: &LanguageState, count: usize) -> SmolStr {
    if count == 0 {
        lang.text("widget.liquidations.filter_symbol_label")
    } else {
        t!(
            lang.translate(),
            "widget.liquidations.filter_symbol_label_count",
            count = count
        )
    }
}

fn symbol_empty_layout(visible: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .flex_grow(1.0)
        .min_width(px(0.0))
        .overflow_hidden();
    if visible { base } else { base.display_none() }
}

fn symbol_chip_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .height(px(22.0))
            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
            .align_center()
            .gap(px(4.0), px(0.0))
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .max_size(px(CHIP_MAX_WIDTH_PX), px(22.0))
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

fn symbol_chip_visual(theme: &Theme, offline: bool) -> (VisualStyle, Color, Color) {
    let p = theme.palette;
    let (bg, text_col, icon_col) = if offline {
        (p.warning_soft, p.warning, p.warning)
    } else {
        (p.control, p.text_primary, p.text_muted)
    };
    (
        VisualStyle::default()
            .with_background(bg)
            .with_radius(theme.radius.base),
        text_col,
        icon_col,
    )
}

fn chip_label_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn mount_symbol_chip_slot(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    initial_sym: Option<&SmolStr>,
    offline: bool,
    remove_a11y: SmolStr,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> SymbolChipSlot {
    let theme = ui.theme.clone();
    let visible = initial_sym.is_some();
    let (vis, text_col, icon_col) = symbol_chip_visual(&theme, offline);
    let root = ui.mount_box(parent, symbol_chip_layout(visible), vis);

    let text = initial_sym
        .cloned()
        .unwrap_or_else(|| SmolStr::new_static(""));
    let label = ui.mount_text_styled(
        root,
        text.clone(),
        chip_label_text_style(&theme, text_col),
        LayoutStyle::default()
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(label, true);
    ui.set_a11y_hidden(label, true);

    let remove_btn = ui.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .size(px(14.0), px(14.0))
            .align_center()
            .justify_center()
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default().with_radius(theme.radius.base),
    );
    ui.set_a11y(remove_btn, accesskit::Role::Button, remove_a11y, None);
    ui.set_focusable(remove_btn, FocusPolicy::TabStop);
    ui.set_cursor(remove_btn, Cursor::Pointer);
    attach_button_motion(ui, remove_btn, Color::TRANSPARENT, None, false);

    let remove_icon = Icon::new(IconName::Close)
        .size(IconSize::Xs.px())
        .color(icon_col)
        .mount(ui, remove_btn);
    ui.window.set_pointer_transparent(remove_icon, true);
    ui.set_a11y_hidden(remove_icon, true);

    let symbol_cell = Rc::new(RefCell::new(initial_sym.cloned()));
    let sym_cb = Rc::clone(&symbol_cell);
    wire_click_handler(ui, remove_btn, false, move || {
        if let Some(sym) = sym_cb.borrow().as_ref().cloned() {
            actions
                .borrow_mut()
                .push(ViewAction::RemoveSelectedSymbol(sym));
        }
    });

    SymbolChipSlot {
        root,
        label,
        remove_btn,
        remove_icon,
        symbol: symbol_cell,
        visible,
        last_sym: text,
        last_offline: offline,
    }
}

fn sync_symbol_chip_slot(
    window: &mut Window,
    theme: &Theme,
    slot: &mut SymbolChipSlot,
    sym: Option<&SmolStr>,
    offline: bool,
) {
    let next_visible = sym.is_some();
    if slot.visible != next_visible {
        slot.visible = next_visible;
        let _ = window.set_layout_style(slot.root, symbol_chip_layout(next_visible));
    }
    let Some(sym) = sym else {
        *slot.symbol.borrow_mut() = None;
        slot.last_sym = SmolStr::new_static("");
        return;
    };

    if slot.last_sym != *sym || slot.last_offline != offline {
        *slot.symbol.borrow_mut() = Some(sym.clone());
        slot.last_sym = sym.clone();
        slot.last_offline = offline;
        let (vis, text_col, icon_col) = symbol_chip_visual(theme, offline);
        let _ = window.set_visual_style(slot.root, vis);
        window.set_text_content(
            slot.label,
            TextContent {
                text: sym.clone(),
                spans: Vec::new(),
                style_override: Some(chip_label_text_style(theme, text_col)),
                version: 1,
            },
        );
        Icon::new(IconName::Close)
            .size(IconSize::Xs.px())
            .color(icon_col)
            .update_node(window, slot.remove_icon, icon_col);
    }
}

fn overflow_badge_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .height(px(20.0))
            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
            .align_center()
            .justify_center()
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn overflow_badge_text_style(theme: &Theme) -> TextStyle {
    let mut ts = theme
        .text_style(TextRole::CompactLabel, theme.palette.text_secondary)
        .tabular();
    ts.wrap = TextWrap::NoWrap;
    ts.max_lines = Some(1);
    ts
}

fn mount_symbol_overflow_badge(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    extra_count: usize,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> SymbolOverflowBadge {
    let theme = ui.theme.clone();
    let p = theme.palette;
    let visible = extra_count > 0;
    let text = if visible {
        format_smolstr!("+{extra_count}")
    } else {
        SmolStr::new_static("")
    };
    let root = ui.mount_box(
        parent,
        overflow_badge_layout(visible),
        VisualStyle::default()
            .with_background(p.control)
            .with_radius(theme.radius.base),
    );
    ui.set_a11y(root, accesskit::Role::Button, text.clone(), None);
    ui.set_focusable(root, FocusPolicy::TabStop);
    ui.set_cursor(root, Cursor::Pointer);
    attach_button_motion(ui, root, p.control, None, false);
    wire_click_handler(ui, root, false, move || {
        actions.borrow_mut().push(ViewAction::OpenSymbolPicker);
    });
    let label = ui.mount_text_styled(
        root,
        text,
        overflow_badge_text_style(&theme),
        LayoutStyle::default(),
    );
    ui.window.set_pointer_transparent(label, true);
    ui.set_a11y_hidden(label, true);

    SymbolOverflowBadge {
        root,
        label,
        visible,
        last_count: extra_count,
    }
}

fn sync_symbol_overflow_badge(
    window: &mut Window,
    badge: &mut SymbolOverflowBadge,
    extra_count: usize,
) {
    let next_visible = extra_count > 0;
    if badge.visible != next_visible {
        badge.visible = next_visible;
        let _ = window.set_layout_style(badge.root, overflow_badge_layout(next_visible));
    }
    if next_visible && badge.last_count != extra_count {
        badge.last_count = extra_count;
        let text = format_smolstr!("+{extra_count}");
        window.set_a11y_label(badge.root, text.clone());
        let _ = window.set_text(badge.label, text);
    } else if !next_visible {
        badge.last_count = 0;
    }
}

fn mount_window_select(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: StatsTimeWindow,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> NodeId {
    let options: Vec<SelectOption> = StatsTimeWindow::ALL
        .iter()
        .map(|&w| {
            let lbl = lang.text(w.label_key());
            SelectOption::new(lbl.clone(), lbl)
        })
        .collect();
    let selected = StatsTimeWindow::ALL
        .iter()
        .position(|&w| w == active)
        .or(Some(0));
    let cur_label = lang.text(active.label_key());
    let trigger = Select::new(options, selected)
        .size(ControlSize::Xs)
        .fit_content(true)
        .popup_min_width(px(96.0))
        .popup_side(PopupSide::Top)
        .popup_align(PopupAlign::Start)
        .mount_with(ui, parent, move |idx| {
            if let Some(&w) = StatsTimeWindow::ALL.get(idx) {
                actions.borrow_mut().push(ViewAction::SelectStatsWindow(w));
            }
        });
    let trigger_node = trigger.root();
    ui.set_a11y(
        trigger_node,
        accesskit::Role::ComboBox,
        lang.text("widget.liquidations.window_label"),
        Some(cur_label),
    );
    trigger_node
}

fn filter_bar_layout(theme: &Theme) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .min_width(px(0.0))
        .height(px(filter_bar_height(theme)))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(FILTER_BAR_PAD_X_PX), px(0.0)))
        .align_center()
        .justify_between()
        .gap(px(FILTER_BAR_GAP_PX), px(0.0))
        .overflow_hidden()
}

fn mount_popup_item_box(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    height: f32,
    label: SmolStr,
) -> NodeId {
    let item_btn = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(height))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .align_center()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_radius(ui.theme.radius.base),
    );
    ui.set_a11y(item_btn, accesskit::Role::MenuItem, label, None);
    ui.set_focusable(item_btn, FocusPolicy::TabStop);
    ui.set_cursor(item_btn, Cursor::Pointer);
    attach_button_motion(ui, item_btn, Color::TRANSPARENT, None, false);
    item_btn
}

fn mount_divider(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    let node = ui.mount_box(
        parent,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(color),
    );
    ui.window.set_pointer_transparent(node, true);
    ui.set_a11y_hidden(node, true);
    node
}

fn mount_stream_pool(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    init: StreamPoolInit,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> StreamPool {
    let StreamPoolInit {
        lane,
        split_mode,
        shown,
        width_tier,
        split_show_time,
    } = init;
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
            StreamLane::Primary => grid_a11y_label(lang),
            StreamLane::SplitShort => lang.text("widget.liquidations.shorts_stream"),
            StreamLane::SplitLong => lang.text("widget.liquidations.longs_stream"),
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
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Secondary,
                ..
            } => {
                act_target
                    .borrow_mut()
                    .push(ViewAction::OpenRowContextMenu(lane, position));
                Propagation::Stop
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

    let overlay_layer = ui.mount_box(
        slot,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(overlay_layer, true);
    ui.set_a11y_hidden(overlay_layer, true);

    let hover = mount_hover_overlay(ui, overlay_layer);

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

    let jump_pill = mount_jump_pill(ui, slot, lane, split_mode, lang, Rc::clone(&actions));

    let eff_row_h = effective_row_height(ui.window, &ui.theme);
    let row_h_cell = Rc::new(Cell::new(eff_row_h));
    let row_h_cb = Rc::clone(&row_h_cell);
    let act_scroll = actions;
    let scrollbar = OverlayScrollbar::vertical().mount(ui, slot, move |next_off| {
        let row_h = row_h_cb.get().max(1.0);
        let row_idx = (next_off / row_h).round().max(0.0) as usize;
        act_scroll
            .borrow_mut()
            .push(ViewAction::SetScroll(lane, row_idx));
    });

    StreamPool {
        lane,
        split_mode,
        slot,
        bars_layer,
        hover,
        hover_slot: None,
        rows_layer,
        jump_pill,
        scrollbar,
        row_h_cell,
        rows: Vec::with_capacity(32),
        visible_count: 0,
        last_rect: LogicalRect::ZERO,
        last_logical_row_h: logical_row_height(&ui.theme),
        last_eff_row_h: eff_row_h,
        width_tier,
        split_show_time,
        shown,
        prev_ids_scratch: Vec::with_capacity(32),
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
            .height(px(22.0))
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
        lang.text("widget.liquidations.jump_latest"),
        None,
    );
    ui.set_a11y_hidden(button, true);
    wire_click_handler(ui, button, false, move || {
        actions.borrow_mut().push(ViewAction::JumpToLatest(lane));
    });

    let icon = Icon::new(IconName::ArrowLineUp)
        .size(px(11.0))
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

fn mount_hover_overlay(ui: &mut UiContext<'_>, parent: NodeId) -> OverlayQuadPair {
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
    OverlayQuadPair {
        row_veil,
        edge_line,
        visible: false,
        last_positive: None,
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

fn mount_dominance_segment(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    mount_motion_quad(
        ui,
        parent,
        VisualStyle::default()
            .with_background(color)
            .with_radius(ui.theme.radius.base),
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
    let default_positive = !matches!(pool.lane, StreamLane::SplitLong);
    let side_col = theme.market_color(default_positive);
    let bar_vis = volume_bar_visual(side_col, LiquidationTier::Normal);
    let flash_vis = VisualStyle::default().with_background(side_col);
    let accent_vis = VisualStyle::default().with_background(side_col);
    let sym_ts = symbol_text_style(theme, theme.palette.text_primary);
    let badge_ts = side_badge_text_style(theme, side_col);
    let price_ts = numeric_text_style(theme, side_col, TextAlign::End);
    let qty_ts = numeric_text_style(theme, theme.palette.text_secondary, TextAlign::End);
    let notional_ts = numeric_text_style(theme, theme.palette.text_primary, TextAlign::End);
    let time_ts = numeric_text_style(theme, theme.palette.text_muted, TextAlign::End);
    let row_lay = data_row_layout(row_h, pool.split_mode);

    let (inst_lay, price_lay, qty_lay, notional_lay, time_lay) = if pool.split_mode {
        (
            split_instrument_col_layout(),
            split_price_col_layout(),
            LayoutStyle::default().display_none(),
            split_notional_col_layout(),
            split_time_col_layout(pool.split_show_time),
        )
    } else {
        (
            unified_instrument_col_layout(),
            unified_price_col_layout(pool.width_tier),
            unified_qty_col_layout(pool.width_tier),
            unified_notional_col_layout(pool.width_tier),
            unified_time_col_layout(pool.width_tier),
        )
    };

    let icon_px = if pool.split_mode { 11.0 } else { 12.0 };
    let badge_lay = if pool.split_mode {
        LayoutStyle::default().display_none()
    } else {
        side_badge_box_layout()
    };

    while pool.rows.len() < required {
        let volume_bar = mount_motion_quad(ui, pool.bars_layer, bar_vis.clone());
        let flash_bar = mount_motion_quad(ui, pool.bars_layer, flash_vis.clone());
        let tier_accent = mount_motion_quad(ui, pool.bars_layer, accent_vis.clone());

        let row_node = ui.mount_box(
            pool.rows_layer,
            row_lay.clone(),
            VisualStyle::default().with_opacity(0.0),
        );
        ui.window.set_pointer_transparent(row_node, true);
        ui.set_a11y_hidden(row_node, true);

        let instrument_cell = ui.mount_box(
            row_node,
            inst_lay
                .clone()
                .row()
                .align_center()
                .gap(px(if pool.split_mode { 3.0 } else { 4.0 }), px(0.0)),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(instrument_cell, true);
        ui.set_a11y_hidden(instrument_cell, true);

        let venue_icon = Icon::new(IconName::BrandBinance)
            .size(px(icon_px))
            .color(theme.palette.text_secondary)
            .mount(ui, instrument_cell);
        ui.window.set_pointer_transparent(venue_icon, true);
        ui.set_a11y_hidden(venue_icon, true);

        let symbol_node = ui.mount_text_styled(
            instrument_cell,
            SmolStr::new_static(""),
            sym_ts.clone(),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(symbol_node, true);
        ui.set_a11y_hidden(symbol_node, true);

        let side_badge_box = ui.mount_box(
            instrument_cell,
            badge_lay.clone(),
            side_badge_visual(theme, default_positive),
        );
        ui.window.set_pointer_transparent(side_badge_box, true);
        ui.set_a11y_hidden(side_badge_box, true);

        let side_badge_text = ui.mount_text_styled(
            side_badge_box,
            SmolStr::new_static(""),
            badge_ts.clone(),
            LayoutStyle::default()
                .width_percent(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(side_badge_text, true);
        ui.set_a11y_hidden(side_badge_text, true);

        let price_node = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            price_ts.clone(),
            price_lay.clone(),
        );
        ui.window.set_pointer_transparent(price_node, true);
        ui.set_a11y_hidden(price_node, true);

        let qty_node = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            qty_ts.clone(),
            qty_lay.clone(),
        );
        ui.window.set_pointer_transparent(qty_node, true);
        ui.set_a11y_hidden(qty_node, true);

        let notional_node = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            notional_ts.clone(),
            notional_lay.clone(),
        );
        ui.window.set_pointer_transparent(notional_node, true);
        ui.set_a11y_hidden(notional_node, true);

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
            tier_accent,
            row_node,
            venue_icon,
            symbol_node,
            side_badge_box,
            side_badge_text,
            price_node,
            qty_node,
            notional_node,
            time_node,
            active: false,
            bound_id: None,
            last_listing_id: None,
            last_venue_icon: None,
            last_symbol_text: SmolStr::new_static(""),
            last_side: None,
            last_tier: LiquidationTier::Normal,
            last_price: None,
            last_qty: None,
            last_notional: None,
            last_ts: None,
            last_tz_secs: i32::MIN,
            last_ms_time: false,
            last_bar_positive: Some(default_positive),
            last_bar_tier: LiquidationTier::Normal,
            last_flash_positive: Some(default_positive),
            flash_active: false,
            accent_width: 0.0,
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
    engine: &'a LiquidationsEngine,
    params: SyncLaneParams,
    flash_flags: FlashReconcileFlags,
    candidates: &'a [FlashCandidate],
}

fn sync_stream_pool(
    ui: &mut UiContext<'_>,
    pool: &mut StreamPool,
    rows: &VecDeque<RawOrder>,
    flash: &mut LiquidationsFlashTracker,
    ctx: PoolSyncContext<'_>,
) {
    let PoolSyncContext {
        theme,
        lang,
        engine,
        params,
        flash_flags,
        candidates,
    } = ctx;
    let SyncLaneParams {
        scroll_offset,
        missed_live_count,
        cap,
        tz_offset,
        scale,
        force_styles,
        ..
    } = params;
    let logical_h = logical_row_height(theme);
    let eff_row_h = effective_row_height(ui.window, theme);
    pool.row_h_cell.set(eff_row_h);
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

    pool.prev_ids_scratch.clear();
    for slot in pool.rows.iter().take(pool.visible_scratch.len()) {
        pool.prev_ids_scratch.push(slot.bound_id);
    }

    flash.reconcile_lane(
        pool.lane,
        &pool.visible_scratch,
        &pool.prev_ids_scratch,
        candidates,
        flash_flags,
        &mut pool.flash_scratch,
    );

    let pos_col = theme.market_color(true);
    let neg_col = theme.market_color(false);
    let sym_ts = symbol_text_style(theme, theme.palette.text_primary);
    let pos_price_ts = numeric_text_style(theme, pos_col, TextAlign::End);
    let neg_price_ts = numeric_text_style(theme, neg_col, TextAlign::End);
    let qty_ts = numeric_text_style(theme, theme.palette.text_secondary, TextAlign::End);
    let normal_notional_ts = numeric_text_style(theme, theme.palette.text_primary, TextAlign::End);
    let pos_notional_ts = numeric_text_style(theme, pos_col, TextAlign::End);
    let neg_notional_ts = numeric_text_style(theme, neg_col, TextAlign::End);
    let time_ts = numeric_text_style(theme, theme.palette.text_muted, TextAlign::End);
    let dim_col = theme.palette.text_dim;
    let badge_short = lang.text("widget.liquidations.badge_short");
    let badge_long = lang.text("widget.liquidations.badge_long");

    let tz_secs = tz_offset.whole_seconds();
    let show_qty = !pool.split_mode && pool.width_tier.shows_qty();
    let show_time = !pool.split_mode || pool.split_show_time;
    let ms_time = !pool.split_mode && pool.width_tier.uses_ms_time();
    let icon_px = if pool.split_mode { 11.0 } else { 12.0 };

    let has_rect = slot_rect.size.width.value() > 1.0 && slot_rect.size.height.value() > 1.0;
    let left_edge = slot_rect.origin.x.value();
    let slot_w = slot_rect.size.width.value();
    let right_edge = left_edge + slot_w;

    pool.visible_count = pool.visible_scratch.len();

    for (idx, row) in pool.visible_scratch.iter().enumerate() {
        let slot = &mut pool.rows[idx];
        let is_pos = row.is_positive_impact();
        let side_col = if is_pos { pos_col } else { neg_col };
        let tier = scale.tier_for(row.notional_f64);
        let volume_ratio = scale.volume_ratio(row.notional_f64);
        let listing = engine.listing(row.listing_id);

        if !slot.active {
            slot.active = true;
            let _ = ui
                .window
                .set_visual_style(slot.row_node, VisualStyle::default());
            ui.window.set_a11y_hidden(slot.row_node, false);
        }

        let venue_icon = listing
            .map(|l| l.venue_icon)
            .unwrap_or_else(|| venue_brand_icon(row.venue));
        if force_styles || slot.last_venue_icon != Some(venue_icon) {
            slot.last_venue_icon = Some(venue_icon);
            Icon::new(venue_icon)
                .size(px(icon_px))
                .color(theme.palette.text_secondary)
                .update_node(ui.window, slot.venue_icon, theme.palette.text_secondary);
        }

        let sym_text = match listing {
            Some(l) => l.unified_symbol.clone(),
            None => SmolStr::new_static("--"),
        };
        if force_styles || slot.last_symbol_text != sym_text {
            slot.last_symbol_text = sym_text.clone();
            ui.window.set_text_content_paint_only(
                slot.symbol_node,
                TextContent::styled(sym_text, sym_ts.clone()),
            );
        }

        if !pool.split_mode && (force_styles || slot.last_side != Some(row.position_side)) {
            let _ = ui
                .window
                .set_visual_style(slot.side_badge_box, side_badge_visual(theme, is_pos));
            let badge_txt = if is_pos {
                badge_short.clone()
            } else {
                badge_long.clone()
            };
            ui.window.set_text_content_paint_only(
                slot.side_badge_text,
                TextContent::styled(badge_txt, side_badge_text_style(theme, side_col)),
            );
        }

        let price_decimals = listing.map(|l| l.price_decimals);
        let qty_decimals = listing.map(|l| l.qty_decimals);
        let price_dirty = force_styles
            || slot.last_price != Some(row.price)
            || slot.last_side != Some(row.position_side)
            || slot.last_listing_id != Some(row.listing_id);
        let qty_dirty = show_qty
            && (force_styles
                || slot.last_qty != Some(row.base_quantity)
                || slot.last_listing_id != Some(row.listing_id));
        let notional_dirty = force_styles
            || slot.last_notional != Some(row.notional)
            || slot.last_tier != tier
            || (tier != LiquidationTier::Normal && slot.last_side != Some(row.position_side));
        let time_dirty = show_time
            && (force_styles
                || slot.last_ts != Some(row.timestamp)
                || slot.last_tz_secs != tz_secs
                || slot.last_ms_time != ms_time);

        if price_dirty {
            let text = format_order_price(row.price, price_decimals);
            let ts = if is_pos {
                pos_price_ts.clone()
            } else {
                neg_price_ts.clone()
            };
            ui.window
                .set_text_content_paint_only(slot.price_node, TextContent::styled(text, ts));
            slot.last_price = Some(row.price);
        }

        if qty_dirty {
            let text = format_order_base_qty(row.base_quantity, qty_decimals);
            let spans = trailing_zero_spans(&text, dim_col);
            ui.window.set_text_content_paint_only(
                slot.qty_node,
                TextContent {
                    text,
                    spans,
                    style_override: Some(qty_ts.clone()),
                    version: 1,
                },
            );
            slot.last_qty = Some(row.base_quantity);
        }

        if notional_dirty {
            let text = format_usd_notional_compact(row.notional_f64);
            let ts = match tier {
                LiquidationTier::Normal => normal_notional_ts.clone(),
                LiquidationTier::Large | LiquidationTier::Whale => {
                    if is_pos {
                        pos_notional_ts.clone()
                    } else {
                        neg_notional_ts.clone()
                    }
                }
            };
            ui.window
                .set_text_content_paint_only(slot.notional_node, TextContent::styled(text, ts));
            slot.last_notional = Some(row.notional);
        }

        if time_dirty {
            let text = if ms_time {
                format_time_ms(row.timestamp, tz_offset)
            } else {
                format_time_sec(row.timestamp, tz_offset)
            };
            ui.window.set_text_content_paint_only(
                slot.time_node,
                TextContent::styled(text, time_ts.clone()),
            );
            slot.last_ts = Some(row.timestamp);
            slot.last_tz_secs = tz_secs;
            slot.last_ms_time = ms_time;
        }

        if slot.bound_id != Some(row.id) {
            ui.window.set_a11y(
                slot.row_node,
                accesskit::Role::Row,
                format_smolstr!("row {}", scroll_offset + idx),
                None,
            );
        }

        slot.bound_id = Some(row.id);
        slot.last_listing_id = Some(row.listing_id);
        slot.last_side = Some(row.position_side);
        slot.last_tier = tier;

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

            if force_styles || slot.last_bar_positive != Some(is_pos) || slot.last_bar_tier != tier
            {
                let _ = ui
                    .window
                    .set_visual_style(slot.volume_bar, volume_bar_visual(side_col, tier));
                let _ = ui.window.set_visual_style(
                    slot.tier_accent,
                    VisualStyle::default().with_background(side_col),
                );
                slot.last_bar_positive = Some(is_pos);
                slot.last_bar_tier = tier;
            }

            let y_changed = (slot.last_y - bar_y).abs() > 0.05 || !slot.bar_initialized;
            let h_changed = (slot.last_h - bar_h).abs() > 0.05 || !slot.bar_initialized;

            if y_changed {
                ui.window
                    .set_motion_scalar(slot.volume_bar, PropertyKind::RectY, bar_y);
                ui.window
                    .set_motion_scalar(slot.flash_bar, PropertyKind::RectY, bar_y);
                ui.window
                    .set_motion_scalar(slot.tier_accent, PropertyKind::RectY, bar_y);
                slot.last_y = bar_y;
            }
            if h_changed {
                ui.window
                    .set_motion_scalar(slot.volume_bar, PropertyKind::RectH, bar_h);
                ui.window
                    .set_motion_scalar(slot.flash_bar, PropertyKind::RectH, bar_h);
                ui.window
                    .set_motion_scalar(slot.tier_accent, PropertyKind::RectH, bar_h);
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

            let want_accent_w = match tier {
                LiquidationTier::Normal => 0.0,
                LiquidationTier::Large => LARGE_ACCENT_WIDTH_PX,
                LiquidationTier::Whale => WHALE_ACCENT_WIDTH_PX,
            };
            if want_accent_w > 0.0 {
                ui.window
                    .set_motion_scalar(slot.tier_accent, PropertyKind::RectX, left_edge);
                ui.window
                    .set_motion_scalar(slot.tier_accent, PropertyKind::RectW, want_accent_w);
                if (slot.accent_width - want_accent_w).abs() > 0.05 || !slot.bar_initialized {
                    ui.window
                        .set_motion_scalar(slot.tier_accent, PropertyKind::Opacity, 1.0);
                    slot.accent_width = want_accent_w;
                }
            } else if slot.accent_width > 0.0 || !slot.bar_initialized {
                ui.window
                    .set_motion_scalar(slot.tier_accent, PropertyKind::Opacity, 0.0);
                ui.window
                    .set_motion_scalar(slot.tier_accent, PropertyKind::RectW, 0.0);
                slot.accent_width = 0.0;
            }

            let flash_action = pool
                .flash_scratch
                .get(idx)
                .copied()
                .unwrap_or(SlotFlashAction::EnsureOff);
            apply_slot_flash(ui.window, theme, slot, flash_action, force_styles);
            slot.bar_initialized = true;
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

    let slot_h = slot_rect.size.height.value();
    if !pool.shown || slot_h <= 0.5 {
        pool.scrollbar.sync(ui.window, 0.0, 0.0, 0.0);
    } else {
        let effective_vp_len = if cap > 0 {
            cap as f32 * eff_row_h
        } else {
            slot_h
        };
        pool.scrollbar.sync(
            ui.window,
            effective_vp_len,
            rows.len() as f32 * eff_row_h,
            scroll_offset as f32 * eff_row_h,
        );
    }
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
            is_positive_impact,
            peak_opacity,
            duration_s,
        } => {
            if force_styles || slot.last_flash_positive != Some(is_positive_impact) {
                let col = theme.market_color(is_positive_impact);
                let _ = window
                    .set_visual_style(slot.flash_bar, VisualStyle::default().with_background(col));
                slot.last_flash_positive = Some(is_positive_impact);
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
        SlotFlashAction::KeepRunning => {}
        SlotFlashAction::TransferRemaining {
            is_positive_impact,
            from_opacity,
            remaining_s,
        } => {
            if force_styles || slot.last_flash_positive != Some(is_positive_impact) {
                let col = theme.market_color(is_positive_impact);
                let _ = window
                    .set_visual_style(slot.flash_bar, VisualStyle::default().with_background(col));
                slot.last_flash_positive = Some(is_positive_impact);
            }
            if from_opacity > 0.004 && remaining_s > 0.01 {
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
            } else if slot.flash_active {
                window.set_motion_scalar(slot.flash_bar, PropertyKind::Opacity, 0.0);
                slot.flash_active = false;
            }
        }
        SlotFlashAction::EnsureOff => {
            if slot.flash_active || !slot.bar_initialized {
                window.set_motion_scalar(slot.flash_bar, PropertyKind::Opacity, 0.0);
                slot.flash_active = false;
            }
        }
    }
}

fn deactivate_row_slot(window: &mut Window, slot: &mut RowSlotDom) {
    if slot.active {
        slot.active = false;
        let _ = window.set_visual_style(slot.row_node, VisualStyle::default().with_opacity(0.0));
        window.set_a11y_hidden(slot.row_node, true);
    }
    if slot.bar_initialized || slot.last_bar_w > 0.0 || slot.flash_active || slot.accent_width > 0.0
    {
        window.set_motion_scalar(slot.volume_bar, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(slot.volume_bar, PropertyKind::RectW, 0.0);
        window.set_motion_scalar(slot.flash_bar, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(slot.tier_accent, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(slot.tier_accent, PropertyKind::RectW, 0.0);
        slot.last_bar_w = 0.0;
        slot.flash_active = false;
        slot.accent_width = 0.0;
        slot.bar_initialized = false;
    }
    slot.bound_id = None;
}

fn sync_jump_pill(
    window: &mut Window,
    theme: &Theme,
    lang: &LanguageState,
    pill: &mut JumpPillDom,
    visible: bool,
    missed_live_count: usize,
    force: bool,
) {
    if !visible {
        hide_jump_pill(window, theme, pill);
        return;
    }
    let text = if missed_live_count > 0 {
        t!(
            lang.translate(),
            "widget.liquidations.jump_latest_count",
            count = missed_live_count
        )
    } else {
        lang.text("widget.liquidations.jump_latest")
    };
    if !pill.visible || force {
        pill.visible = true;
        let _ = window.set_visual_style(pill.button, jump_pill_visual(theme, true));
        window.set_pointer_transparent(pill.button, false);
        window.set_a11y_hidden(pill.button, false);
    }
    if force || pill.last_text != text {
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
    let _ = window.set_visual_style(pill.button, jump_pill_visual(theme, false));
    window.set_pointer_transparent(pill.button, true);
    window.set_a11y_hidden(pill.button, true);
}

fn clear_stream_pool(window: &mut Window, theme: &Theme, pool: &mut StreamPool) {
    pool.visible_count = 0;
    for slot in &mut pool.rows {
        deactivate_row_slot(window, slot);
    }
    hide_overlay_pair(window, &mut pool.hover);
    pool.hover_slot = None;
    hide_jump_pill(window, theme, &mut pool.jump_pill);
    pool.scrollbar.sync(window, 0.0, 0.0, 0.0);
}

fn restyle_stream_pool(window: &mut Window, theme: &Theme, pool: &mut StreamPool, row_h: f32) {
    pool.row_h_cell.set(effective_row_height(window, theme));
    pool.scrollbar.sync_theme(window, theme);
    let lay = data_row_layout(row_h, pool.split_mode);
    for slot in &mut pool.rows {
        let _ = window.set_layout_style(slot.row_node, lay.clone());
        slot.last_bar_positive = None;
        slot.last_flash_positive = None;
        slot.last_venue_icon = None;
    }
    pool.hover.last_positive = None;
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
    target: Option<(HoverTarget, PositionSide)>,
    eff_row_h: f32,
    hairline: f32,
) {
    let Some((t, side)) = target.filter(|(t, _)| t.lane == pool.lane) else {
        hide_overlay_pair(window, &mut pool.hover);
        pool.hover_slot = None;
        return;
    };
    if !pool.shown || pool.visible_count == 0 || t.visible_slot >= pool.visible_count {
        hide_overlay_pair(window, &mut pool.hover);
        pool.hover_slot = None;
        return;
    }
    let rect = window.node_screen_rect(pool.slot);
    if rect.size.width.value() <= 1.0 || rect.size.height.value() <= 1.0 {
        hide_overlay_pair(window, &mut pool.hover);
        pool.hover_slot = None;
        return;
    }

    let is_pos = matches!(side, PositionSide::Short);
    let (row_y, row_h) = row_node_vertical_span(
        window,
        pool.rows.get(t.visible_slot).map(|s| s.row_node),
        rect,
        eff_row_h,
        t.visible_slot,
    );
    if pool.hover.last_positive != Some(is_pos) {
        let col = theme.market_color(is_pos);
        let _ = window.set_visual_style(
            pool.hover.edge_line,
            VisualStyle::default().with_background(col.with_opacity(HOVER_EDGE_LINE_OPACITY)),
        );
        pool.hover.last_positive = Some(is_pos);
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
    pool.hover_slot = Some(t.visible_slot);
}

fn hide_overlay_pair(window: &mut Window, pair: &mut OverlayQuadPair) {
    if !pair.visible {
        return;
    }
    pair.visible = false;
    window.set_motion_scalar(pair.row_veil, PropertyKind::Opacity, 0.0);
    window.set_motion_scalar(pair.row_veil, PropertyKind::RectW, 0.0);
    window.set_motion_scalar(pair.edge_line, PropertyKind::Opacity, 0.0);
    window.set_motion_scalar(pair.edge_line, PropertyKind::RectW, 0.0);
}

fn set_motion_rect(window: &mut Window, node: NodeId, x: f32, y: f32, w: f32, h: f32) {
    window.set_motion_scalar(node, PropertyKind::RectX, x);
    window.set_motion_scalar(node, PropertyKind::RectY, y);
    window.set_motion_scalar(node, PropertyKind::RectW, w);
    window.set_motion_scalar(node, PropertyKind::RectH, h);
}

fn volume_bar_visual(side_col: Color, tier: LiquidationTier) -> VisualStyle {
    let (a0, a1) = match tier {
        LiquidationTier::Normal => (0.04, 0.14),
        LiquidationTier::Large => (0.09, 0.22),
        LiquidationTier::Whale => (0.14, 0.30),
    };
    VisualStyle::default().with_gradient(GradientStyle {
        kind: GradientKind::Horizontal,
        start: side_col.with_opacity(a0),
        end: side_col.with_opacity(a1),
    })
}

fn side_badge_visual(theme: &Theme, is_positive_impact: bool) -> VisualStyle {
    let col = theme.market_color(is_positive_impact);
    VisualStyle::default()
        .with_background(col.with_opacity(0.14))
        .with_radius(theme.radius.base)
}

fn jump_pill_visual(theme: &Theme, visible: bool) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(blend_over(p.glass_floating, p.canvas))
        .with_radius(theme.radius.base)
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
        .gap(px(6.0), px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn split_header_row_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HEADER_HEIGHT_PX))
        .flex_shrink(0.0)
        .align_center()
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
        .padding(LogicalEdges::xy(px(4.0), px(0.0)))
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
        .relative()
        .overflow_hidden()
}

fn data_row_layout(row_h: f32, split_mode: bool) -> LayoutStyle {
    let (pad_x, gap_x) = if split_mode { (4.0, 4.0) } else { (8.0, 6.0) };
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(row_h))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(pad_x), px(0.0)))
        .align_center()
        .gap(px(gap_x), px(0.0))
        .overflow_hidden()
}

fn unified_instrument_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn unified_price_col_layout(tier: UnifiedWidthTier) -> LayoutStyle {
    let w = match tier {
        UnifiedWidthTier::Narrow => 74.0,
        UnifiedWidthTier::Medium => 88.0,
        UnifiedWidthTier::Wide => 92.0,
    };
    LayoutStyle::default()
        .width(px(w))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn unified_qty_col_layout(tier: UnifiedWidthTier) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(82.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if tier.shows_qty() {
        base
    } else {
        base.display_none()
    }
}

fn unified_notional_col_layout(tier: UnifiedWidthTier) -> LayoutStyle {
    let w = match tier {
        UnifiedWidthTier::Narrow => 64.0,
        UnifiedWidthTier::Medium => 76.0,
        UnifiedWidthTier::Wide => 82.0,
    };
    LayoutStyle::default()
        .width(px(w))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn unified_time_col_layout(tier: UnifiedWidthTier) -> LayoutStyle {
    let w = match tier {
        UnifiedWidthTier::Narrow => 54.0,
        UnifiedWidthTier::Medium => 60.0,
        UnifiedWidthTier::Wide => 84.0,
    };
    LayoutStyle::default()
        .width(px(w))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn split_instrument_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.25)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn split_price_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn split_notional_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(0.95)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn split_time_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(54.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn side_badge_box_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width(px(18.0))
        .height(px(15.0))
        .flex_shrink(0.0)
        .align_center()
        .justify_center()
        .overflow_hidden()
}

fn summary_metric_layout(show_usd: bool) -> LayoutStyle {
    let w = if show_usd { 104.0 } else { 42.0 };
    LayoutStyle::default()
        .width(px(w))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn header_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn micro_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn popup_item_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn symbol_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn side_badge_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = TextAlign::Center;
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

fn summary_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn trailing_zero_spans(text: &SmolStr, dim_color: Color) -> Vec<TextSpan> {
    let Some(start) = find_trailing_zero_start(text.as_str()) else {
        return Vec::new();
    };
    vec![TextSpan {
        start,
        end: text.len(),
        color: Some(dim_color),
        font_weight: None,
        font_slant: None,
        underline: None,
    }]
}

pub fn logical_row_height(theme: &Theme) -> f32 {
    theme.chrome.compact_row_height.value().max(18.0)
}

pub fn effective_row_height(window: &Window, theme: &Theme) -> f32 {
    let dpr = window.scale().value().max(1.0);
    let phys = scale_logical_length(logical_row_height(theme), dpr).max(1.0);
    phys / dpr
}

fn row_inset_logical(window: &Window) -> f32 {
    let dpr = window.scale().value().max(1.0);
    snap_hairline_px(1.0, dpr) / dpr
}

fn row_node_vertical_span(
    window: &Window,
    row_node: Option<NodeId>,
    slot_rect: LogicalRect,
    eff_row_h: f32,
    idx: usize,
) -> (f32, f32) {
    if let Some(node) = row_node {
        let r = window.node_screen_rect(node);
        if r.size.height.value() > 1.0 {
            return (r.origin.y.value(), r.size.height.value());
        }
    }
    (
        slot_rect.origin.y.value() + (idx as f32) * eff_row_h,
        eff_row_h,
    )
}

fn pool_geometry_changed(
    window: &Window,
    pool: &StreamPool,
    logical_h: f32,
    eff_row_h: f32,
    inset: f32,
) -> bool {
    if !pool.shown {
        return false;
    }
    let rect = window.node_screen_rect(pool.slot);
    if !rects_close(rect, pool.last_rect) {
        return true;
    }
    if (logical_h - pool.last_logical_row_h).abs() > 0.05
        || (eff_row_h - pool.last_eff_row_h).abs() > 0.05
    {
        return true;
    }
    if let Some(first) = pool.rows.first()
        && first.active
        && first.bar_initialized
    {
        let r = window.node_screen_rect(first.row_node);
        if r.size.height.value() > 1.0 {
            let expected_y = r.origin.y.value() + inset;
            if (first.last_y - expected_y).abs() > 0.25 {
                return true;
            }
        }
    }
    false
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= 0.25
        && (a.origin.y.value() - b.origin.y.value()).abs() <= 0.25
        && (a.size.width.value() - b.size.width.value()).abs() <= 0.25
        && (a.size.height.value() - b.size.height.value()).abs() <= 0.25
}

pub const HOVER_CARD_WIDTH_PX: f32 = 264.0;
const HOVER_CARD_ROW_HEIGHT_PX: f32 = 18.0;
const HOVER_CARD_LABEL_COUNT: usize = 6;
const HOVER_CARD_VALUE_COUNT: usize = 5;

const fn hover_card_tier_index(tier: LiquidationTier) -> usize {
    match tier {
        LiquidationTier::Normal => 0,
        LiquidationTier::Large => 1,
        LiquidationTier::Whale => 2,
    }
}

const fn hover_card_venue_index(venue: VenueId) -> usize {
    match venue {
        VenueId::Binance => 0,
        VenueId::Okx => 1,
        VenueId::Hyperliquid => 2,
        VenueId::Longbridge => 3,
        VenueId::Polymarket => 4,
    }
}

fn hover_card_symbol_style(theme: &Theme) -> TextStyle {
    let mut ts = theme
        .text_style(TextRole::ControlLabel, theme.palette.text_primary)
        .with_weight(600);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn hover_card_badge_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Center;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_card_label_style(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_card_venue_name_style(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, theme.palette.text_primary);
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_card_value_style(theme: &Theme, color: Color, text: &str) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = TextAlign::End;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    if text.len() > 16 || !text.is_ascii() {
        ts.overflow = TextOverflow::Ellipsis;
        ts.max_lines = Some(1);
    } else {
        ts.overflow = TextOverflow::Clip;
    }
    ts
}

fn hover_card_tier_badge_visual(theme: &Theme, tier: LiquidationTier) -> VisualStyle {
    let col = match tier {
        LiquidationTier::Whale => theme.palette.danger,
        LiquidationTier::Large | LiquidationTier::Normal => theme.palette.warning,
    };
    VisualStyle::default()
        .with_background(col.with_opacity(0.14))
        .with_radius(theme.radius.base)
}

fn hover_card_tier_color(theme: &Theme, tier: LiquidationTier) -> Color {
    match tier {
        LiquidationTier::Whale => theme.palette.danger,
        LiquidationTier::Large | LiquidationTier::Normal => theme.palette.warning,
    }
}

fn hover_card_kv_row_layout(theme: &Theme) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HOVER_CARD_ROW_HEIGHT_PX))
        .flex_shrink(0.0)
        .align_center()
        .justify_between()
        .gap(theme.spacing.sm, px(0.0))
        .overflow_hidden()
}

#[derive(Clone, PartialEq, Eq)]
pub struct HoverCardLabels {
    pub venue: SmolStr,
    pub price: SmolStr,
    pub notional: SmolStr,
    pub quantity: SmolStr,
    pub contracts: SmolStr,
    pub time: SmolStr,
    pub side_short: SmolStr,
    pub side_long: SmolStr,
    pub badge_large: SmolStr,
    pub badge_whale: SmolStr,
    pub venue_names: [SmolStr; VenueId::ALL.len()],
}

impl HoverCardLabels {
    pub fn from_language(lang: &LanguageState) -> Self {
        Self {
            venue: lang.text("widget.liquidations.venue"),
            price: lang.text("common.price"),
            notional: lang.text("widget.liquidations.notional_usd"),
            quantity: lang.text("widget.liquidations.quantity"),
            contracts: lang.text("widget.liquidations.contracts_label"),
            time: lang.text("common.time"),
            side_short: lang.text("widget.liquidations.side_short_liq"),
            side_long: lang.text("widget.liquidations.side_long_liq"),
            badge_large: lang.text("widget.liquidations.badge_large"),
            badge_whale: lang.text("widget.liquidations.badge_whale"),
            venue_names: VenueId::ALL.map(|venue| venue_display_name(venue, lang)),
        }
    }

    fn kv_label_texts(&self) -> [&SmolStr; HOVER_CARD_LABEL_COUNT] {
        [
            &self.venue,
            &self.price,
            &self.notional,
            &self.quantity,
            &self.contracts,
            &self.time,
        ]
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct HoverCardPayload {
    pub venue: VenueId,
    pub symbol: SmolStr,
    pub position_side: PositionSide,
    pub tier: LiquidationTier,
    pub price: SmolStr,
    pub notional: SmolStr,
    pub quantity: SmolStr,
    pub contracts: SmolStr,
    pub time: SmolStr,
}

#[derive(Clone, Copy)]
struct HoverCardBadgeRowNodes {
    row: NodeId,
    tier_badge: Option<(NodeId, NodeId)>,
    short_badge: NodeId,
    short_text: NodeId,
    long_badge: NodeId,
    long_text: NodeId,
}

#[derive(Clone, Copy)]
struct HoverCardVenueChipNodes {
    chip: NodeId,
    icon: NodeId,
    name: NodeId,
}

#[derive(Clone, Copy)]
struct HoverCardNodes {
    symbol_node: NodeId,
    badge_row: NodeId,
    tier_rows: [HoverCardBadgeRowNodes; 3],
    divider: NodeId,
    venue_chips: [HoverCardVenueChipNodes; VenueId::ALL.len()],
    label_nodes: [NodeId; HOVER_CARD_LABEL_COUNT],
    value_nodes: [NodeId; HOVER_CARD_VALUE_COUNT],
}

fn mount_hover_card_badge_pill(
    c: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    visual: VisualStyle,
    text: SmolStr,
    text_color: Color,
) -> (NodeId, NodeId) {
    let box_node = c.mount_box(parent, layout, visual);
    c.window.set_pointer_transparent(box_node, true);
    c.set_a11y_hidden(box_node, true);
    let text_node = c.mount_text_styled(
        box_node,
        text,
        hover_card_badge_text_style(&c.theme, text_color),
        LayoutStyle::default().flex_shrink(0.0),
    );
    c.window.set_pointer_transparent(text_node, true);
    c.set_a11y_hidden(text_node, true);
    (box_node, text_node)
}

fn mount_hover_card_tier_row(
    c: &mut UiContext<'_>,
    parent: NodeId,
    tier: LiquidationTier,
    labels: &HoverCardLabels,
) -> HoverCardBadgeRowNodes {
    let theme = c.theme.clone();
    let sp = theme.spacing;
    let row = c.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .row()
            .width_percent(1.0)
            .height_percent(1.0)
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_opacity(0.0),
    );
    c.window.set_pointer_transparent(row, true);
    c.set_a11y_hidden(row, true);

    let tier_badge = match tier {
        LiquidationTier::Normal => None,
        LiquidationTier::Large | LiquidationTier::Whale => {
            let text = match tier {
                LiquidationTier::Large => labels.badge_large.clone(),
                LiquidationTier::Whale => labels.badge_whale.clone(),
                LiquidationTier::Normal => SmolStr::new_static(""),
            };
            Some(mount_hover_card_badge_pill(
                c,
                row,
                LayoutStyle::default()
                    .row()
                    .height_percent(1.0)
                    .align_center()
                    .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                    .flex_shrink(0.0),
                hover_card_tier_badge_visual(&theme, tier),
                text,
                hover_card_tier_color(&theme, tier),
            ))
        }
    };

    let side_slot = c.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .height_percent(1.0)
            .relative()
            .align_center()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    c.window.set_pointer_transparent(side_slot, true);
    c.set_a11y_hidden(side_slot, true);

    let side_pill_layout = LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .row()
        .height_percent(1.0)
        .align_center()
        .padding(LogicalEdges::xy(px(6.0), px(0.0)));
    let (short_badge, short_text) = mount_hover_card_badge_pill(
        c,
        side_slot,
        side_pill_layout.clone(),
        VisualStyle::default().with_opacity(0.0),
        labels.side_short.clone(),
        theme.market_color(true),
    );
    let (long_badge, long_text) = mount_hover_card_badge_pill(
        c,
        side_slot,
        side_pill_layout,
        VisualStyle::default().with_opacity(0.0),
        labels.side_long.clone(),
        theme.market_color(false),
    );

    HoverCardBadgeRowNodes {
        row,
        tier_badge,
        short_badge,
        short_text,
        long_badge,
        long_text,
    }
}

pub struct LiquidationsHoverCard {
    handle: PersistentHoverCardHandle,
    nodes: HoverCardNodes,
    labels: HoverCardLabels,
    last_payload: Option<HoverCardPayload>,
    surface_painted: bool,
}

impl LiquidationsHoverCard {
    pub fn mount(ui: &mut UiContext<'_>, lang: &LanguageState) -> Self {
        let labels = HoverCardLabels::from_language(lang);
        let captured = Rc::new(Cell::new(None));
        let captured_out = Rc::clone(&captured);
        let labels_init = labels.clone();
        let sp = ui.theme.spacing;

        let handle = HoverCard::new()
            .side(PopupSide::Left)
            .align(PopupAlign::Center)
            .offset(8.0)
            .margin(6.0)
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::all(sp.sm))
            .mount_persistent(ui, move |c, root| {
                let theme = c.theme.clone();
                let p = theme.palette;
                let sp = theme.spacing;

                let symbol_row = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(HOVER_CARD_ROW_HEIGHT_PX))
                        .flex_shrink(0.0)
                        .align_center()
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(symbol_row, true);
                c.set_a11y_hidden(symbol_row, true);

                let symbol_node = c.mount_text_styled(
                    symbol_row,
                    SmolStr::new_static(""),
                    hover_card_symbol_style(&theme),
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(symbol_node, true);
                c.set_a11y_hidden(symbol_node, true);

                let badge_row = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(HOVER_CARD_ROW_HEIGHT_PX))
                        .flex_shrink(0.0)
                        .relative()
                        .align_center()
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(badge_row, true);
                c.set_a11y_hidden(badge_row, true);

                let tier_rows = [
                    mount_hover_card_tier_row(c, badge_row, LiquidationTier::Normal, &labels_init),
                    mount_hover_card_tier_row(c, badge_row, LiquidationTier::Large, &labels_init),
                    mount_hover_card_tier_row(c, badge_row, LiquidationTier::Whale, &labels_init),
                ];

                let divider = mount_divider(c, root, p.divider);
                c.set_a11y_hidden(divider, true);

                let label_style = hover_card_label_style(&theme);
                let venue_row = c.mount_box(
                    root,
                    hover_card_kv_row_layout(&theme),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(venue_row, true);
                c.set_a11y_hidden(venue_row, true);

                let venue_label = c.mount_text_styled(
                    venue_row,
                    labels_init.venue.clone(),
                    label_style.clone(),
                    LayoutStyle::default().flex_shrink(0.0),
                );
                c.window.set_pointer_transparent(venue_label, true);
                c.set_a11y_hidden(venue_label, true);

                let venue_slot = c.mount_box(
                    venue_row,
                    LayoutStyle::default()
                        .row()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .height_percent(1.0)
                        .relative()
                        .align_center()
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(venue_slot, true);
                c.set_a11y_hidden(venue_slot, true);

                let venue_name_style = hover_card_venue_name_style(&theme);
                let venue_chips = std::array::from_fn(|idx| {
                    let venue = VenueId::ALL[idx];
                    let chip = c.mount_box(
                        venue_slot,
                        LayoutStyle::default()
                            .absolute()
                            .inset_right_top(px(0.0), px(0.0))
                            .row()
                            .height_percent(1.0)
                            .align_center()
                            .gap(sp.xs, px(0.0)),
                        VisualStyle::default().with_opacity(0.0),
                    );
                    c.window.set_pointer_transparent(chip, true);
                    c.set_a11y_hidden(chip, true);

                    let icon = Icon::new(venue_brand_icon(venue))
                        .size(IconSize::Xs.px())
                        .color(p.text_secondary)
                        .mount(c, chip);
                    c.window.set_pointer_transparent(icon, true);
                    c.set_a11y_hidden(icon, true);

                    let name = c.mount_text_styled(
                        chip,
                        labels_init.venue_names[idx].clone(),
                        venue_name_style.clone(),
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(name, true);
                    c.set_a11y_hidden(name, true);

                    HoverCardVenueChipNodes { chip, icon, name }
                });

                let kv_texts = [
                    labels_init.price,
                    labels_init.notional,
                    labels_init.quantity,
                    labels_init.contracts,
                    labels_init.time,
                ];
                let mut label_vec = Vec::with_capacity(HOVER_CARD_LABEL_COUNT);
                label_vec.push(venue_label);
                let mut value_vec = Vec::with_capacity(HOVER_CARD_VALUE_COUNT);
                for text in kv_texts {
                    let row = c.mount_box(
                        root,
                        hover_card_kv_row_layout(&theme),
                        VisualStyle::default(),
                    );
                    c.window.set_pointer_transparent(row, true);
                    c.set_a11y_hidden(row, true);
                    let lbl = c.mount_text_styled(
                        row,
                        text,
                        label_style.clone(),
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(lbl, true);
                    c.set_a11y_hidden(lbl, true);
                    let val = c.mount_text_styled(
                        row,
                        SmolStr::new_static(""),
                        hover_card_value_style(&theme, p.text_primary, ""),
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_basis(px(0.0))
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );
                    c.window.set_pointer_transparent(val, true);
                    c.set_a11y_hidden(val, true);
                    label_vec.push(lbl);
                    value_vec.push(val);
                }

                captured_out.set(Some(HoverCardNodes {
                    symbol_node,
                    badge_row,
                    tier_rows,
                    divider,
                    venue_chips,
                    label_nodes: [
                        label_vec[0],
                        label_vec[1],
                        label_vec[2],
                        label_vec[3],
                        label_vec[4],
                        label_vec[5],
                    ],
                    value_nodes: [
                        value_vec[0],
                        value_vec[1],
                        value_vec[2],
                        value_vec[3],
                        value_vec[4],
                    ],
                }));
            });

        let _ = ui
            .window
            .set_visual_style(handle.root(), VisualStyle::default().with_opacity(0.0));

        Self {
            handle,
            nodes: captured.get().expect("liquidations hover card nodes"),
            labels,
            last_payload: None,
            surface_painted: false,
        }
    }

    pub fn root(&self) -> Option<NodeId> {
        self.is_visible().then_some(self.handle.root())
    }

    pub const fn is_visible(&self) -> bool {
        self.handle.is_visible()
    }

    pub const fn symbol_node(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.nodes.symbol_node)
        } else {
            None
        }
    }

    pub const fn badge_row_node(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.nodes.badge_row)
        } else {
            None
        }
    }

    pub fn active_badges(&self) -> Option<(Option<NodeId>, NodeId)> {
        if !self.handle.is_visible() {
            return None;
        }
        let payload = self.last_payload.as_ref()?;
        let row = self.nodes.tier_rows[hover_card_tier_index(payload.tier)];
        let side_node = match payload.position_side {
            PositionSide::Short => row.short_badge,
            PositionSide::Long => row.long_badge,
        };
        Some((row.tier_badge.map(|(box_node, _)| box_node), side_node))
    }

    pub const fn divider_node(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.nodes.divider)
        } else {
            None
        }
    }

    pub const fn label_nodes(&self) -> Option<&[NodeId; HOVER_CARD_LABEL_COUNT]> {
        if self.handle.is_visible() {
            Some(&self.nodes.label_nodes)
        } else {
            None
        }
    }

    pub fn active_venue_chip(&self) -> Option<(NodeId, NodeId, NodeId)> {
        if !self.handle.is_visible() {
            return None;
        }
        let venue = self.last_payload.as_ref()?.venue;
        let chip = self.nodes.venue_chips[hover_card_venue_index(venue)];
        Some((chip.chip, chip.icon, chip.name))
    }

    pub const fn value_nodes(&self) -> Option<&[NodeId; HOVER_CARD_VALUE_COUNT]> {
        if self.handle.is_visible() {
            Some(&self.nodes.value_nodes)
        } else {
            None
        }
    }

    pub fn show(&mut self, ui: &mut UiContext<'_>, anchor: NodeId, payload: HoverCardPayload) {
        let theme = ui.theme.clone();
        if !self.surface_painted && ui.window.is_alive(self.handle.root()) {
            self.surface_painted = true;
            self.handle.apply_theme(ui.window, &theme);
        }
        self.apply_payload(ui.window, &theme, payload);
        self.handle.show_anchored(ui.window, anchor, &theme);
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.handle.hide(window, theme);
        self.sync_hidden_cull(window);
    }

    pub fn sync_hidden_cull(&mut self, window: &mut Window) {
        if !self.surface_painted || self.handle.is_visible() {
            return;
        }
        let root = self.handle.root();
        if !window.is_alive(root) {
            self.surface_painted = false;
            return;
        }
        if window.node_motion(root).opacity.unwrap_or(0.0) <= 0.001 {
            self.surface_painted = false;
            let _ = window.set_visual_style(root, VisualStyle::default().with_opacity(0.0));
        }
    }

    pub fn apply_theme_and_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
    ) {
        if !window.is_alive(self.handle.root()) {
            return;
        }
        let next_labels = HoverCardLabels::from_language(lang);
        let locale_changed = self.labels != next_labels;
        self.labels = next_labels;

        if self.surface_painted {
            self.handle.apply_theme(window, theme);
        }
        let p = theme.palette;
        let _ = window.set_visual_style(
            self.nodes.divider,
            VisualStyle::default().with_background(p.divider),
        );

        let label_style = hover_card_label_style(theme);
        for (idx, text) in self.labels.kv_label_texts().into_iter().enumerate() {
            let content = TextContent::styled(text.clone(), label_style.clone());
            if locale_changed {
                window.set_text_content(self.nodes.label_nodes[idx], content);
            } else {
                window.set_text_content_paint_only(self.nodes.label_nodes[idx], content);
            }
        }

        let venue_name_style = hover_card_venue_name_style(theme);
        for (idx, chip) in self.nodes.venue_chips.into_iter().enumerate() {
            let venue = VenueId::ALL[idx];
            Icon::new(venue_brand_icon(venue))
                .size(IconSize::Xs.px())
                .color(p.text_secondary)
                .update_node(window, chip.icon, p.text_secondary);
            let content = TextContent::styled(
                self.labels.venue_names[idx].clone(),
                venue_name_style.clone(),
            );
            if locale_changed {
                window.set_text_content(chip.name, content);
            } else {
                window.set_text_content_paint_only(chip.name, content);
            }
        }

        let short_style = hover_card_badge_text_style(theme, theme.market_color(true));
        let long_style = hover_card_badge_text_style(theme, theme.market_color(false));
        let tiers = [
            LiquidationTier::Normal,
            LiquidationTier::Large,
            LiquidationTier::Whale,
        ];
        for (idx, row) in self.nodes.tier_rows.into_iter().enumerate() {
            let tier = tiers[idx];
            if let Some((tier_box, tier_text)) = row.tier_badge {
                let _ =
                    window.set_visual_style(tier_box, hover_card_tier_badge_visual(theme, tier));
                let text = match tier {
                    LiquidationTier::Large => self.labels.badge_large.clone(),
                    LiquidationTier::Whale => self.labels.badge_whale.clone(),
                    LiquidationTier::Normal => SmolStr::new_static(""),
                };
                let content = TextContent::styled(
                    text,
                    hover_card_badge_text_style(theme, hover_card_tier_color(theme, tier)),
                );
                if locale_changed {
                    window.set_text_content(tier_text, content);
                } else {
                    window.set_text_content_paint_only(tier_text, content);
                }
            }
            let short_content =
                TextContent::styled(self.labels.side_short.clone(), short_style.clone());
            let long_content =
                TextContent::styled(self.labels.side_long.clone(), long_style.clone());
            if locale_changed {
                window.set_text_content(row.short_text, short_content);
                window.set_text_content(row.long_text, long_content);
            } else {
                window.set_text_content_paint_only(row.short_text, short_content);
                window.set_text_content_paint_only(row.long_text, long_content);
            }
        }

        if let Some(payload) = self.last_payload.take() {
            let active_tier_idx = hover_card_tier_index(payload.tier);
            let _ = window.set_visual_style(
                self.nodes.tier_rows[active_tier_idx].row,
                VisualStyle::default().with_opacity(0.0),
            );
            let _ = window.set_visual_style(
                self.nodes.venue_chips[hover_card_venue_index(payload.venue)].chip,
                VisualStyle::default().with_opacity(0.0),
            );
            self.apply_payload(window, theme, payload);
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.handle.unmount(window);
        self.last_payload = None;
        self.surface_painted = false;
    }

    fn apply_payload(&mut self, window: &mut Window, theme: &Theme, payload: HoverCardPayload) {
        let nodes = self.nodes;
        let p = theme.palette;
        let prev = self.last_payload.as_ref();

        if prev.is_none_or(|old| old.symbol != payload.symbol) {
            window.set_text_content_paint_only(
                nodes.symbol_node,
                TextContent::styled(payload.symbol.clone(), hover_card_symbol_style(theme)),
            );
        }

        let tier_changed = prev.is_none_or(|old| old.tier != payload.tier);
        let side_changed = prev.is_none_or(|old| old.position_side != payload.position_side);
        if tier_changed || side_changed {
            let next_tier_idx = hover_card_tier_index(payload.tier);
            let prev_tier_idx = prev.map(|old| hover_card_tier_index(old.tier));
            if prev_tier_idx != Some(next_tier_idx) {
                if let Some(old_idx) = prev_tier_idx {
                    let _ = window.set_visual_style(
                        nodes.tier_rows[old_idx].row,
                        VisualStyle::default().with_opacity(0.0),
                    );
                }
                let _ = window
                    .set_visual_style(nodes.tier_rows[next_tier_idx].row, VisualStyle::default());
            }
            let row = nodes.tier_rows[next_tier_idx];
            let is_short = matches!(payload.position_side, PositionSide::Short);
            let _ = window.set_visual_style(
                row.short_badge,
                if is_short {
                    side_badge_visual(theme, true)
                } else {
                    VisualStyle::default().with_opacity(0.0)
                },
            );
            let _ = window.set_visual_style(
                row.long_badge,
                if is_short {
                    VisualStyle::default().with_opacity(0.0)
                } else {
                    side_badge_visual(theme, false)
                },
            );
        }

        if prev.is_none_or(|old| old.venue != payload.venue) {
            if let Some(old_venue) = prev.map(|old| old.venue) {
                let _ = window.set_visual_style(
                    nodes.venue_chips[hover_card_venue_index(old_venue)].chip,
                    VisualStyle::default().with_opacity(0.0),
                );
            }
            let _ = window.set_visual_style(
                nodes.venue_chips[hover_card_venue_index(payload.venue)].chip,
                VisualStyle::default(),
            );
        }

        let is_positive = matches!(payload.position_side, PositionSide::Short);
        let side_col = theme.market_color(is_positive);

        if prev.is_none_or(|old| old.price != payload.price) {
            window.set_text_content_paint_only(
                nodes.value_nodes[0],
                TextContent::styled(
                    payload.price.clone(),
                    hover_card_value_style(theme, p.text_primary, payload.price.as_str()),
                ),
            );
        }
        if side_changed || prev.is_none_or(|old| old.notional != payload.notional) {
            window.set_text_content_paint_only(
                nodes.value_nodes[1],
                TextContent::styled(
                    payload.notional.clone(),
                    hover_card_value_style(theme, side_col, payload.notional.as_str()),
                ),
            );
        }
        if prev.is_none_or(|old| old.quantity != payload.quantity) {
            window.set_text_content_paint_only(
                nodes.value_nodes[2],
                TextContent::styled(
                    payload.quantity.clone(),
                    hover_card_value_style(theme, p.text_primary, payload.quantity.as_str()),
                ),
            );
        }
        if prev.is_none_or(|old| old.contracts != payload.contracts) {
            window.set_text_content_paint_only(
                nodes.value_nodes[3],
                TextContent::styled(
                    payload.contracts.clone(),
                    hover_card_value_style(theme, p.text_secondary, payload.contracts.as_str()),
                ),
            );
        }
        if prev.is_none_or(|old| old.time != payload.time) {
            window.set_text_content_paint_only(
                nodes.value_nodes[4],
                TextContent::styled(
                    payload.time.clone(),
                    hover_card_value_style(theme, p.text_muted, payload.time.as_str()),
                ),
            );
        }

        self.last_payload = Some(payload);
    }
}
