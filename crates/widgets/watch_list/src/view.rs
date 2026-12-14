use std::{cell::RefCell, rc::Rc};

use i18n::t;
use market_model::VenueId;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::Window,
    chart::{ChartContent, ColoredMesh, ColoredVertex, DiscInstance, PolylineLayer},
    color::Color,
    controls::{
        button::{ButtonTone, IconButton},
        feedback::{AlertBanner, AlertTone},
        input::TextInput,
    },
    event::{KeyCode, Modifiers, PointerButton},
    interaction::{
        EventPhase, PopupAlign, PopupId, PopupKind, PopupPlacement, PopupSide, Propagation,
        RoutedEvent,
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{attach_button_motion, wire_click_handler},
        surface::GlassOverlay,
    },
    math::{
        LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, px, scale_logical_length,
        snap_hairline_px,
    },
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextSpan, TextStyle, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    config::{
        MAX_WATCH_LIST_ENTRIES, MAX_WATCH_LISTS, SortDirection, WatchListSort, WatchListSortColumn,
    },
    engine::{
        ActiveMarketWindow, BreadthStats, FilterPolarity, SparklineRing, UniverseEntry, UniverseId,
        WatchListEngine,
    },
    flash::{FlashCandidate, FlashReconcileFlags, SlotFlashAction, WatchListFlashTracker},
    format::{FormattedSpanText, PriceDirection, venue_display_name},
    stream::StreamHealth,
};

pub const TAB_BAR_HEIGHT_PX: f32 = 28.0;
pub const FILTER_BAR_HEIGHT_PX: f32 = 28.0;
pub const HEADER_HEIGHT_PX: f32 = 24.0;
pub const FOOTER_HEIGHT_PX: f32 = 26.0;
pub const MEDIUM_BREAKPOINT_PX: f32 = 440.0;
pub const WIDE_BREAKPOINT_PX: f32 = 680.0;
pub const ULTRA_WIDE_BREAKPOINT_PX: f32 = 820.0;

const FIXED_CHROME_PX: f32 = TAB_BAR_HEIGHT_PX
    + 1.0
    + FILTER_BAR_HEIGHT_PX
    + 1.0
    + HEADER_HEIGHT_PX
    + 1.0
    + 1.0
    + FOOTER_HEIGHT_PX;
const ROW_PAD_LEFT_PX: f32 = 16.0;
const ROW_PAD_RIGHT_PX: f32 = 8.0;
const COL_GAP_PX: f32 = 6.0;
const PIN_ICON_SIZE_PX: f32 = 9.0;
const INSTRUMENT_COL_GAP_PX: f32 = 4.0;
const INSTRUMENT_PIN_GUTTER_PX: f32 = PIN_ICON_SIZE_PX + INSTRUMENT_COL_GAP_PX;
const HEADER_PILL_HEIGHT_PX: f32 = 20.0;
const SPARKLINE_COL_W_PX: f32 = 60.0;
const SPARKLINE_W_PX: f32 = 56.0;
const SPARKLINE_H_PX: f32 = 18.0;
const PCT_COL_W_PX: f32 = 72.0;
const PCT_PILL_W_PX: f32 = 68.0;
const PCT_PILL_H_PX: f32 = 20.0;
const RANGE_COL_W_PX: f32 = 64.0;
const RANGE_TRACK_W_PX: f32 = 56.0;
const RANGE_DOT_PX: f32 = 5.0;
const HOVER_ACTION_BTN_PX: f32 = 20.0;
const HOVER_CLUSTER_W_PX: f32 = 68.0;
const DRAG_HANDLE_W_PX: f32 = 14.0;
const HOVER_ROW_OPACITY: f32 = 0.045;
const HOVER_EDGE_OPACITY: f32 = 0.42;
const SELECTED_ACCENT_W_PX: f32 = 2.0;
const BREADTH_TRACK_W_PX: f32 = 64.0;
const BREADTH_BAR_H_PX: f32 = 5.0;
const BREADTH_SPRING_STIFFNESS: f64 = 300.0;
const POPUP_Z_INDEX: i32 = 940;
const OVERLAY_Z_INDEX: i32 = 12;

fn pixel_spring(stiffness: f64) -> TransitionCurve {
    let mut cfg = SpringConfig::critical(stiffness, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    TransitionCurve::Spring(cfg)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WidthTier {
    Narrow,
    Medium,
    Wide,
    UltraWide,
}

impl WidthTier {
    pub fn from_width(width: f32) -> Self {
        if width >= ULTRA_WIDE_BREAKPOINT_PX {
            Self::UltraWide
        } else if width >= WIDE_BREAKPOINT_PX {
            Self::Wide
        } else if width >= MEDIUM_BREAKPOINT_PX {
            Self::Medium
        } else {
            Self::Narrow
        }
    }

    pub const fn shows_column(self, col: WatchColumn) -> bool {
        match col {
            WatchColumn::Instrument | WatchColumn::Price | WatchColumn::ChangePercent => true,
            WatchColumn::Notional => matches!(self, Self::Medium | Self::Wide | Self::UltraWide),
            WatchColumn::Change | WatchColumn::Volume => {
                matches!(self, Self::Wide | Self::UltraWide)
            }
            WatchColumn::Sparkline | WatchColumn::RangeBar => matches!(self, Self::UltraWide),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum WatchColumn {
    Instrument = 0,
    Sparkline = 1,
    Price = 2,
    Change = 3,
    ChangePercent = 4,
    RangeBar = 5,
    Volume = 6,
    Notional = 7,
}

impl WatchColumn {
    pub const ALL: [Self; 8] = [
        Self::Instrument,
        Self::Sparkline,
        Self::Price,
        Self::Change,
        Self::ChangePercent,
        Self::RangeBar,
        Self::Volume,
        Self::Notional,
    ];

    pub const fn sort_column(self) -> Option<WatchListSortColumn> {
        match self {
            Self::Instrument => Some(WatchListSortColumn::Instrument),
            Self::Price => Some(WatchListSortColumn::Price),
            Self::Change => Some(WatchListSortColumn::Change),
            Self::ChangePercent => Some(WatchListSortColumn::ChangePercent),
            Self::Volume => Some(WatchListSortColumn::Volume),
            Self::Notional => Some(WatchListSortColumn::Notional),
            Self::Sparkline | Self::RangeBar => None,
        }
    }

    pub const fn is_right_aligned(self) -> bool {
        matches!(
            self,
            Self::Price | Self::Change | Self::ChangePercent | Self::Volume | Self::Notional
        )
    }

    pub const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    OpenPicker,
    DismissBanner,
    SwitchList(usize),
    CreateList,
    BeginRenameList(usize),
    CommitRenameList(SmolStr),
    CancelRenameList,
    DeleteList(usize),
    OpenTabContextMenu(usize, LogicalPoint),
    SetSearch(SmolStr),
    ClearSearch,
    FocusSearch,
    SetPolarity(FilterPolarity),
    OpenVenueMenu,
    SetVenueFilter(Option<VenueId>),
    ToggleSort(WatchListSortColumn),
    HeaderHover(WatchColumn, bool),
    TablePointerMove(LogicalPoint),
    TablePointerLeave,
    ClickSlot(usize),
    OpenRowContextMenu(usize, LogicalPoint),
    BeginDrag(usize),
    FinishDrag(LogicalPoint),
    Scroll(f32),
    StepHighlight(i32),
    RemoveHighlighted,
    EscapePressed,
    HoverPin,
    HoverRetry,
    HoverRemove,
    ContextPin(UniverseId),
    ContextMoveTo(UniverseId, usize),
    ContextCopyTo(UniverseId, usize),
    ContextCopySymbol(UniverseId),
    ContextRetry(UniverseId),
    ContextRemoveActive(UniverseId),
    ContextRemoveAll(UniverseId),
    RetryAllFailed,
    PopupDismissed,
}

#[derive(Clone, Copy, Debug)]
pub struct RowSyncOptions {
    pub scroll_offset: usize,
    pub cap: usize,
    pub allow_flash: bool,
    pub force_styles: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverRowTarget {
    pub visible_slot: usize,
    pub projected_index: usize,
    pub id: UniverseId,
}

struct TabSlotDom {
    root: NodeId,
    label: NodeId,
    indicator: NodeId,
    shown: bool,
    active: bool,
    last_label: SmolStr,
}

struct HeaderColDom {
    col: WatchColumn,
    root: NodeId,
    label: NodeId,
    sort_icon: NodeId,
    last_text: SmolStr,
    last_sort: Option<SortDirection>,
    hovered: bool,
    last_hovered: bool,
}

struct RowSlotDom {
    flash_bar: NodeId,
    row_node: NodeId,
    cells: [NodeId; 8],
    pin_icon: NodeId,
    venue_icon: NodeId,
    symbol_node: NodeId,
    health_dot: NodeId,
    price_node: NodeId,
    change_node: NodeId,
    pct_pill: NodeId,
    pct_text: NodeId,
    range_na: NodeId,
    volume_node: NodeId,
    notional_node: NodeId,
    unloaded_notice: NodeId,
    active: bool,
    bound_id: Option<UniverseId>,
    last_selected: bool,
    last_pinned: bool,
    last_loaded: bool,
    last_icon: Option<IconName>,
    last_symbol: SmolStr,
    last_health_kind: u8,
    last_price: SmolStr,
    last_price_dim: Option<usize>,
    last_price_dir: Option<PriceDirection>,
    last_change: SmolStr,
    last_change_dim: Option<usize>,
    last_pct: SmolStr,
    last_range_na: bool,
    last_volume: SmolStr,
    last_notional: SmolStr,
    last_unloaded_text: SmolStr,
    last_flash_up: Option<bool>,
    flash_active: bool,
    last_local_y: f32,
}

struct HoverActionDom {
    cluster: NodeId,
    retry_btn: NodeId,
    retry_icon: NodeId,
    pin_btn: NodeId,
    pin_icon: NodeId,
    remove_btn: NodeId,
    remove_icon: NodeId,
    visible: bool,
    retry_visible: bool,
    last_pinned: bool,
    last_y: f32,
    last_symbol: SmolStr,
}

struct HoverDragDom {
    handle: NodeId,
    icon: NodeId,
    visible: bool,
    last_y: f32,
}

struct ActivePopupDom {
    popup_id: PopupId,
    root: NodeId,
}

pub struct WatchListView {
    body_root: NodeId,
    banner_slot: NodeId,
    banner_shown: bool,
    last_banner_text: Option<SmolStr>,
    tab_bar: NodeId,
    tab_scroll: NodeId,
    tab_slots: Vec<TabSlotDom>,
    new_list_btn: NodeId,
    new_list_icon: NodeId,
    tab_divider: NodeId,
    rename_bar: NodeId,
    rename_input_slot: NodeId,
    rename_text_node: Option<NodeId>,
    rename_active: bool,
    filter_bar: NodeId,
    search_text_node: NodeId,
    clear_search_btn: NodeId,
    clear_search_visible: bool,
    polarity_btns: [(FilterPolarity, NodeId, NodeId); 3],
    last_polarity: FilterPolarity,
    venue_btn: NodeId,
    venue_label: NodeId,
    last_venue_text: SmolStr,
    filter_divider: NodeId,
    header_cols: Vec<HeaderColDom>,
    header_divider: NodeId,
    table_slot: NodeId,
    backdrop_layer: NodeId,
    selected_veil: NodeId,
    selected_accent: NodeId,
    selected_visible: bool,
    last_selected_local_y: f32,
    hover_veil: NodeId,
    hover_edge: NodeId,
    hover_visible: bool,
    last_hover_local_y: f32,
    last_hover_edge_y: f32,
    drag_indicator: NodeId,
    drag_indicator_visible: bool,
    table_chart_canvas: NodeId,
    last_chart_sig: Option<u64>,
    chart_has_content: bool,
    last_spark_col_x: f32,
    last_spark_col_w: f32,
    last_range_col_x: f32,
    last_range_col_w: f32,
    rows_layer: NodeId,
    empty_notice: NodeId,
    empty_notice_shown: bool,
    last_empty_notice: SmolStr,
    rows: Vec<RowSlotDom>,
    hover_drag: HoverDragDom,
    hover_actions: HoverActionDom,
    footer_divider: NodeId,
    footer_bar: NodeId,
    breadth_up_label: NodeId,
    breadth_down_label: NodeId,
    breadth_track: NodeId,
    breadth_up_bar: NodeId,
    breadth_down_bar: NodeId,
    breadth_initialized: bool,
    breadth_up_w: f32,
    breadth_down_x: f32,
    breadth_down_w: f32,
    retry_all_btn: NodeId,
    retry_all_label: NodeId,
    retry_all_visible: bool,
    last_retry_all_text: SmolStr,
    capacity_label: NodeId,
    last_capacity_text: SmolStr,
    last_up_text: SmolStr,
    last_down_text: SmolStr,
    width_tier: WidthTier,
    visible_count: usize,
    last_slot_rect: LogicalRect,
    last_eff_row_h: f32,
    last_logical_row_h: f32,
    last_overlay_row_h: f32,
    last_overlay_hairline: f32,
    active_popup: Option<ActivePopupDom>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    pressed_slot: Rc<RefCell<Option<usize>>>,
    dragging_active: Rc<RefCell<bool>>,
    prev_keys_scratch: Vec<Option<u16>>,
    visible_keys_scratch: Vec<u16>,
    flash_actions_scratch: Vec<SlotFlashAction>,
}

impl WatchListView {
    pub fn mount(
        body_slot: NodeId,
        toolbar_slot: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let actions = Rc::new(RefCell::new(Vec::with_capacity(24)));
        let pressed_slot: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));
        let dragging_active: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));

        mount_pane_toolbar(ui, toolbar_slot, lang, Rc::clone(&actions));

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
            lang.text("widget.watch_list.table"),
            None,
        );

        let banner_slot =
            ui.mount_box(body_root, banner_slot_layout(false), VisualStyle::default());

        let tab_bar = ui.mount_surface(
            body_root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .min_width(px(0.0))
                .height(px(TAB_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(4.0), px(0.0))
                .overflow_hidden(),
        );

        let tab_scroll = ui.mount_box(
            tab_bar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .height_percent(1.0)
                .align_center()
                .gap(px(2.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            tab_scroll,
            accesskit::Role::TabList,
            lang.text("widget.names.watch_list"),
            None,
        );

        let mut tab_slots = Vec::with_capacity(MAX_WATCH_LISTS);
        for idx in 0..MAX_WATCH_LISTS {
            tab_slots.push(mount_tab_slot(
                ui,
                tab_scroll,
                idx,
                idx == 0,
                Rc::clone(&actions),
            ));
        }

        let new_list_btn = ui.mount_box(
            tab_bar,
            LayoutStyle::default()
                .row()
                .size(px(20.0), px(20.0))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
                .overflow_hidden(),
            VisualStyle::default().with_radius(theme.radius.control),
        );
        ui.set_a11y(
            new_list_btn,
            accesskit::Role::Button,
            lang.text("widget.watch_list.new_list"),
            None,
        );
        ui.set_focusable(new_list_btn, FocusPolicy::TabStop);
        ui.set_cursor(new_list_btn, Cursor::Pointer);
        ui.window
            .set_tooltip(new_list_btn, Some(lang.text("widget.watch_list.new_list")));
        attach_button_motion(ui, new_list_btn, Color::TRANSPARENT, None, false);
        let q_new = Rc::clone(&actions);
        wire_click_handler(ui, new_list_btn, false, move || {
            q_new.borrow_mut().push(ViewAction::CreateList);
        });
        let new_list_icon = Icon::new(IconName::Plus)
            .size(px(12.0))
            .color(p.text_secondary)
            .mount(ui, new_list_btn);
        ui.window.set_pointer_transparent(new_list_icon, true);

        let tab_divider = mount_divider(ui, body_root, p.divider);

        let rename_bar =
            ui.mount_surface(body_root, SurfaceRole::FlatRow, rename_bar_layout(false));
        let rename_input_slot = ui.mount_box(
            rename_bar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .height_percent(1.0)
                .align_center()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let filter_bar = ui.mount_surface(
            body_root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .min_width(px(0.0))
                .height(px(FILTER_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(6.0), px(3.0)))
                .align_center()
                .gap(px(4.0), px(0.0))
                .overflow_hidden(),
        );

        let search_wrap = ui.mount_box(
            filter_bar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(72.0))
                .height(px(22.0))
                .relative()
                .align_center()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let q_search_change = Rc::clone(&actions);
        let q_search_submit = Rc::clone(&actions);
        let (search_box, search_text_node) = TextInput::new("")
            .placeholder(lang.text("widget.watch_list.search_placeholder"))
            .size(ControlSize::Xs)
            .leading_icon(IconName::Search)
            .a11y_label(lang.text("widget.watch_list.search_placeholder"))
            .mount_with(
                ui,
                search_wrap,
                move |next| {
                    q_search_change
                        .borrow_mut()
                        .push(ViewAction::SetSearch(next));
                },
                move |val| {
                    q_search_submit
                        .borrow_mut()
                        .push(ViewAction::SetSearch(val));
                },
            );
        let _ = ui.window.set_layout_style(
            search_box,
            LayoutStyle::default()
                .row()
                .fill()
                .min_width(px(0.0))
                .padding(LogicalEdges {
                    left: px(6.0),
                    right: px(20.0),
                    top: px(0.0),
                    bottom: px(0.0),
                })
                .align_center()
                .gap(px(4.0), px(0.0))
                .overflow_hidden(),
        );
        let q_search_esc = Rc::clone(&actions);
        ui.window
            .on_event(search_text_node, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::KeyDown {
                    key: KeyCode::Escape,
                    ..
                } = ev.event
                {
                    q_search_esc.borrow_mut().push(ViewAction::ClearSearch);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let clear_search_btn = ui.mount_box(
            search_wrap,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_right_top(px(2.0), px(2.0))
                .size(px(18.0), px(18.0))
                .align_center()
                .justify_center()
                .overflow_hidden(),
            VisualStyle::default()
                .with_radius(theme.radius.micro)
                .with_opacity(0.0),
        );
        ui.set_z_index(clear_search_btn, 4);
        ui.window.set_pointer_transparent(clear_search_btn, true);
        ui.set_a11y(
            clear_search_btn,
            accesskit::Role::Button,
            lang.text("widget.watch_list.clear_filter"),
            None,
        );
        ui.set_a11y_hidden(clear_search_btn, true);
        ui.set_cursor(clear_search_btn, Cursor::Pointer);
        let clear_ic = Icon::new(IconName::Close)
            .size(px(10.0))
            .color(p.text_muted)
            .mount(ui, clear_search_btn);
        ui.window.set_pointer_transparent(clear_ic, true);
        let q_clear = Rc::clone(&actions);
        wire_click_handler(ui, clear_search_btn, false, move || {
            q_clear.borrow_mut().push(ViewAction::ClearSearch);
        });

        let polarity_group = ui.mount_box(
            filter_bar,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(px(2.0), px(0.0)),
            VisualStyle::default(),
        );
        let pol_all = mount_polarity_pill(
            ui,
            polarity_group,
            FilterPolarity::All,
            lang.text("widget.watch_list.filter_all"),
            true,
            Rc::clone(&actions),
        );
        let pol_up = mount_polarity_pill(
            ui,
            polarity_group,
            FilterPolarity::UpOnly,
            lang.text("widget.watch_list.filter_up"),
            false,
            Rc::clone(&actions),
        );
        let pol_down = mount_polarity_pill(
            ui,
            polarity_group,
            FilterPolarity::DownOnly,
            lang.text("widget.watch_list.filter_down"),
            false,
            Rc::clone(&actions),
        );

        let venue_all_text = lang.text("widget.watch_list.filter_venue_all");
        let venue_btn = ui.mount_box(
            filter_bar,
            LayoutStyle::default()
                .row()
                .height(px(20.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .flex_shrink(0.0)
                .align_center()
                .gap(px(3.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(p.control_subtle)
                .with_border(px(1.0), p.content_border)
                .with_radius(theme.radius.control),
        );
        ui.set_a11y(
            venue_btn,
            accesskit::Role::ComboBox,
            venue_all_text.clone(),
            Some(venue_all_text.clone()),
        );
        ui.set_focusable(venue_btn, FocusPolicy::TabStop);
        ui.set_cursor(venue_btn, Cursor::Pointer);
        attach_button_motion(
            ui,
            venue_btn,
            p.control_subtle,
            Some(p.content_border),
            false,
        );
        let q_venue = Rc::clone(&actions);
        wire_click_handler(ui, venue_btn, false, move || {
            q_venue.borrow_mut().push(ViewAction::OpenVenueMenu);
        });
        let venue_filter_icon = Icon::new(IconName::Filter)
            .size(px(10.0))
            .color(p.text_muted)
            .mount(ui, venue_btn);
        ui.window.set_pointer_transparent(venue_filter_icon, true);
        let venue_label = ui.mount_text_styled(
            venue_btn,
            venue_all_text.clone(),
            micro_text_style(&theme, p.text_secondary, TextAlign::Start),
            LayoutStyle::default().flex_shrink(0.0).overflow_hidden(),
        );
        ui.window.set_pointer_transparent(venue_label, true);

        let filter_divider = mount_divider(ui, body_root, p.divider);

        let initial_tier = WidthTier::from_width(ui.window.viewport().width.value());
        let header_row = ui.mount_box(
            body_root,
            row_bar_layout(HEADER_HEIGHT_PX),
            VisualStyle::default(),
        );
        ui.set_a11y(header_row, accesskit::Role::Row, "header", None);
        let mut header_cols = Vec::with_capacity(WatchColumn::ALL.len());
        for col in WatchColumn::ALL {
            header_cols.push(mount_header_col(
                ui,
                header_row,
                col,
                initial_tier,
                Rc::clone(&actions),
            ));
        }

        let header_divider = mount_divider(ui, body_root, p.divider);

        let table_slot = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_focusable(table_slot, FocusPolicy::TabStop);
        ui.set_cursor(table_slot, Cursor::Pointer);

        wire_table_slot_events(
            ui,
            body_root,
            table_slot,
            search_text_node,
            Rc::clone(&actions),
            Rc::clone(&pressed_slot),
            Rc::clone(&dragging_active),
        );

        let backdrop_layer = ui.mount_box(
            table_slot,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(backdrop_layer, true);
        ui.set_a11y_hidden(backdrop_layer, true);

        let eff_row_h = effective_row_height(ui.window, &theme);
        let hairline = snap_hairline_px(1.0, ui.window.scale().value().max(1.0));

        let selected_veil = mount_row_overlay_node(
            ui,
            backdrop_layer,
            None,
            eff_row_h,
            VisualStyle::default().with_background(p.accent_soft),
        );
        let selected_accent = mount_row_overlay_node(
            ui,
            backdrop_layer,
            Some(SELECTED_ACCENT_W_PX),
            eff_row_h,
            VisualStyle::default().with_background(p.accent),
        );
        let hover_veil = mount_row_overlay_node(
            ui,
            backdrop_layer,
            None,
            eff_row_h,
            VisualStyle::default().with_background(Color::srgb(1.0, 1.0, 1.0, HOVER_ROW_OPACITY)),
        );
        let hover_edge = mount_row_overlay_node(
            ui,
            backdrop_layer,
            None,
            hairline,
            VisualStyle::default().with_background(p.accent.with_opacity(HOVER_EDGE_OPACITY)),
        );
        let drag_indicator = mount_row_overlay_node(
            ui,
            backdrop_layer,
            None,
            2.0,
            VisualStyle::default().with_background(p.accent),
        );
        ui.set_z_index(drag_indicator, OVERLAY_Z_INDEX + 2);

        let table_chart_canvas = ui.mount_chart(
            table_slot,
            ChartContent::new(),
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(table_chart_canvas, true);
        ui.set_a11y_hidden(table_chart_canvas, true);

        let rows_layer = ui.mount_box(
            table_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(rows_layer, true);

        let empty_notice = ui.mount_text_styled(
            table_slot,
            SmolStr::new_static(""),
            meta_text_style(&theme, p.text_muted, TextAlign::Center),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(24.0))
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(12.0), px(0.0)))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(empty_notice, true);
        ui.set_a11y_hidden(empty_notice, true);

        let hover_drag = mount_hover_drag_handle(
            ui,
            table_slot,
            eff_row_h,
            lang,
            Rc::clone(&actions),
            Rc::clone(&dragging_active),
        );
        let hover_actions =
            mount_hover_action_cluster(ui, table_slot, eff_row_h, lang, Rc::clone(&actions));

        let footer_divider = mount_divider(ui, body_root, p.divider);
        let footer_bar = ui.mount_surface(
            body_root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .min_width(px(0.0))
                .height(px(FOOTER_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
        );
        ui.set_a11y(
            footer_bar,
            accesskit::Role::Meter,
            lang.text("widget.watch_list.breadth_summary"),
            None,
        );

        let footer_left = ui.mount_box(
            footer_bar,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(0.0)
                .gap(px(5.0), px(0.0)),
            VisualStyle::default(),
        );
        let breadth_up_label = ui.mount_text_styled(
            footer_left,
            SmolStr::new_static("0"),
            numeric_micro_style(&theme, p.market_up, TextAlign::Start),
            LayoutStyle::default().width(px(24.0)).flex_shrink(0.0),
        );
        let breadth_track = ui.mount_box(
            footer_left,
            LayoutStyle::default()
                .width(px(BREADTH_TRACK_W_PX))
                .height(px(BREADTH_BAR_H_PX))
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(p.divider)
                .with_radius(px(2.5)),
        );
        let breadth_up_bar = mount_motion_rect_node(
            ui,
            breadth_track,
            VisualStyle::default()
                .with_background(p.market_up)
                .with_radius(px(2.5)),
        );
        let breadth_down_bar = mount_motion_rect_node(
            ui,
            breadth_track,
            VisualStyle::default()
                .with_background(p.market_down)
                .with_radius(px(2.5)),
        );
        let breadth_down_label = ui.mount_text_styled(
            footer_left,
            SmolStr::new_static("0"),
            numeric_micro_style(&theme, p.market_down, TextAlign::End),
            LayoutStyle::default().width(px(24.0)).flex_shrink(0.0),
        );

        let footer_right = ui.mount_box(
            footer_bar,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(0.0)
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        let retry_all_btn = ui.mount_box(
            footer_right,
            LayoutStyle::default()
                .row()
                .width(px(88.0))
                .height(px(18.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
                .overflow_hidden(),
            retry_all_visual(&theme, false),
        );
        ui.window.set_pointer_transparent(retry_all_btn, true);
        ui.set_a11y_hidden(retry_all_btn, true);
        ui.set_cursor(retry_all_btn, Cursor::Pointer);
        let q_retry_all = Rc::clone(&actions);
        wire_click_handler(ui, retry_all_btn, false, move || {
            q_retry_all.borrow_mut().push(ViewAction::RetryAllFailed);
        });
        let retry_all_label = ui.mount_text_styled(
            retry_all_btn,
            SmolStr::new_static(""),
            micro_text_style(&theme, p.danger, TextAlign::Center),
            LayoutStyle::default()
                .width_percent(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(retry_all_label, true);

        let capacity_label = ui.mount_text_styled(
            footer_right,
            SmolStr::new_static("0 · 0/100"),
            numeric_micro_style(&theme, p.text_muted, TextAlign::End),
            LayoutStyle::default().width(px(68.0)).flex_shrink(0.0),
        );

        Self {
            body_root,
            banner_slot,
            banner_shown: false,
            last_banner_text: None,
            tab_bar,
            tab_scroll,
            tab_slots,
            new_list_btn,
            new_list_icon,
            tab_divider,
            rename_bar,
            rename_input_slot,
            rename_text_node: None,
            rename_active: false,
            filter_bar,
            search_text_node,
            clear_search_btn,
            clear_search_visible: false,
            polarity_btns: [pol_all, pol_up, pol_down],
            last_polarity: FilterPolarity::All,
            venue_btn,
            venue_label,
            last_venue_text: venue_all_text,
            filter_divider,
            header_cols,
            header_divider,
            table_slot,
            backdrop_layer,
            selected_veil,
            selected_accent,
            selected_visible: false,
            last_selected_local_y: -1.0,
            hover_veil,
            hover_edge,
            hover_visible: false,
            last_hover_local_y: -1.0,
            last_hover_edge_y: -1.0,
            drag_indicator,
            drag_indicator_visible: false,
            table_chart_canvas,
            last_chart_sig: None,
            chart_has_content: false,
            last_spark_col_x: 0.0,
            last_spark_col_w: 0.0,
            last_range_col_x: 0.0,
            last_range_col_w: 0.0,
            rows_layer,
            empty_notice,
            empty_notice_shown: false,
            last_empty_notice: SmolStr::new_static(""),
            rows: Vec::with_capacity(32),
            hover_drag,
            hover_actions,
            footer_divider,
            footer_bar,
            breadth_up_label,
            breadth_down_label,
            breadth_track,
            breadth_up_bar,
            breadth_down_bar,
            breadth_initialized: false,
            breadth_up_w: 0.0,
            breadth_down_x: 0.0,
            breadth_down_w: 0.0,
            retry_all_btn,
            retry_all_label,
            retry_all_visible: false,
            last_retry_all_text: SmolStr::new_static(""),
            capacity_label,
            last_capacity_text: SmolStr::new_static("0 · 0/100"),
            last_up_text: SmolStr::new_static("0"),
            last_down_text: SmolStr::new_static("0"),
            width_tier: initial_tier,
            visible_count: 0,
            last_slot_rect: LogicalRect::ZERO,
            last_eff_row_h: eff_row_h,
            last_logical_row_h: logical_row_height(&theme),
            last_overlay_row_h: eff_row_h,
            last_overlay_hairline: hairline,
            active_popup: None,
            actions,
            pressed_slot,
            dragging_active,
            prev_keys_scratch: Vec::with_capacity(32),
            visible_keys_scratch: Vec::with_capacity(32),
            flash_actions_scratch: Vec::with_capacity(32),
        }
    }

    pub fn remount_toolbar(
        &self,
        ui: &mut UiContext<'_>,
        toolbar_slot: NodeId,
        lang: &LanguageState,
    ) {
        ui.clear_children(toolbar_slot);
        mount_pane_toolbar(ui, toolbar_slot, lang, Rc::clone(&self.actions));
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.clear();
        let mut guard = self.actions.borrow_mut();
        out.append(&mut *guard);
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn table_slot(&self) -> NodeId {
        self.table_slot
    }

    pub const fn search_text_node(&self) -> NodeId {
        self.search_text_node
    }

    pub const fn venue_btn(&self) -> NodeId {
        self.venue_btn
    }

    pub const fn new_list_btn(&self) -> NodeId {
        self.new_list_btn
    }

    pub const fn retry_all_btn(&self) -> NodeId {
        self.retry_all_btn
    }

    pub const fn hover_pin_btn(&self) -> NodeId {
        self.hover_actions.pin_btn
    }

    pub const fn hover_retry_btn(&self) -> NodeId {
        self.hover_actions.retry_btn
    }

    pub const fn hover_remove_btn(&self) -> NodeId {
        self.hover_actions.remove_btn
    }

    pub const fn hover_drag_handle(&self) -> NodeId {
        self.hover_drag.handle
    }

    pub fn tab_node(&self, idx: usize) -> Option<NodeId> {
        self.tab_slots.get(idx).map(|s| s.root)
    }

    pub fn header_col_node(&self, col: WatchColumn) -> NodeId {
        self.header_cols[col.index()].root
    }

    pub fn header_label_node(&self, col: WatchColumn) -> NodeId {
        self.header_cols[col.index()].label
    }

    pub fn polarity_btn_node(&self, polarity: FilterPolarity) -> NodeId {
        self.polarity_btns
            .iter()
            .find(|(pol, _, _)| *pol == polarity)
            .map(|(_, btn, _)| *btn)
            .expect("polarity button")
    }

    pub fn row_node(&self, slot: usize) -> Option<NodeId> {
        self.rows.get(slot).map(|r| r.row_node)
    }

    pub fn row_cell_node(&self, slot: usize, col: WatchColumn) -> Option<NodeId> {
        self.rows.get(slot).map(|r| r.cells[col.index()])
    }

    pub fn row_pin_icon_node(&self, slot: usize) -> Option<NodeId> {
        self.rows.get(slot).map(|r| r.pin_icon)
    }

    pub fn row_venue_icon_node(&self, slot: usize) -> Option<NodeId> {
        self.rows.get(slot).map(|r| r.venue_icon)
    }

    pub fn row_volume_node(&self, slot: usize) -> Option<NodeId> {
        self.rows.get(slot).map(|r| r.volume_node)
    }

    pub fn row_notional_node(&self, slot: usize) -> Option<NodeId> {
        self.rows.get(slot).map(|r| r.notional_node)
    }

    pub const fn hover_veil_node(&self) -> NodeId {
        self.hover_veil
    }

    pub const fn hover_edge_node(&self) -> NodeId {
        self.hover_edge
    }

    pub const fn selected_veil_node(&self) -> NodeId {
        self.selected_veil
    }

    pub const fn selected_accent_node(&self) -> NodeId {
        self.selected_accent
    }

    pub const fn hover_pin_icon_node(&self) -> NodeId {
        self.hover_actions.pin_icon
    }

    pub const fn hover_action_cluster_node(&self) -> NodeId {
        self.hover_actions.cluster
    }

    pub const fn table_chart_canvas(&self) -> NodeId {
        self.table_chart_canvas
    }

    pub fn row_flash_node(&self, slot: usize) -> Option<NodeId> {
        self.rows.get(slot).map(|r| r.flash_bar)
    }

    pub fn active_popup_root(&self) -> Option<NodeId> {
        self.active_popup.as_ref().map(|p| p.root)
    }

    pub const fn width_tier(&self) -> WidthTier {
        self.width_tier
    }

    pub const fn visible_count(&self) -> usize {
        self.visible_count
    }

    pub fn set_dragging_flag(&self, dragging: bool) {
        *self.dragging_active.borrow_mut() = dragging;
    }

    pub fn clear_pressed_slot(&self) {
        *self.pressed_slot.borrow_mut() = None;
    }

    pub fn sync_banner(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        banner: Option<&SmolStr>,
    ) {
        let same = self.last_banner_text.as_ref() == banner;
        if same && self.banner_shown == banner.is_some() {
            return;
        }
        self.last_banner_text = banner.cloned();
        ui.clear_children(self.banner_slot);
        match banner {
            Some(msg) => {
                self.banner_shown = true;
                let _ = ui
                    .window
                    .set_layout_style(self.banner_slot, banner_slot_layout(true));
                let banner_root = AlertBanner::new(msg.clone(), AlertTone::Warning)
                    .mount(ui, self.banner_slot)
                    .root();
                let q = Rc::clone(&self.actions);
                IconButton::new(IconName::Close, lang.text("common.close"))
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .mount_with(ui, banner_root, move || {
                        q.borrow_mut().push(ViewAction::DismissBanner);
                    });
            }
            None => {
                self.banner_shown = false;
                let _ = ui
                    .window
                    .set_layout_style(self.banner_slot, banner_slot_layout(false));
            }
        }
    }

    pub fn begin_rename_input(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        current_name: &str,
    ) {
        ui.clear_children(self.rename_input_slot);
        self.rename_active = true;
        let _ = ui
            .window
            .set_layout_style(self.rename_bar, rename_bar_layout(true));
        let q_submit = Rc::clone(&self.actions);
        let q_cancel = Rc::clone(&self.actions);
        let (box_node, text_node) = TextInput::new(current_name)
            .placeholder(lang.text("widget.watch_list.list_name_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(lang.text("widget.watch_list.rename_list"))
            .mount_with(
                ui,
                self.rename_input_slot,
                |_| {},
                move |val| {
                    q_submit
                        .borrow_mut()
                        .push(ViewAction::CommitRenameList(val));
                },
            );
        let _ = ui.window.set_layout_style(
            box_node,
            LayoutStyle::default()
                .row()
                .fill()
                .min_width(px(0.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .overflow_hidden(),
        );
        ui.window
            .on_event(text_node, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::KeyDown {
                    key: KeyCode::Escape,
                    ..
                } = ev.event
                {
                    q_cancel.borrow_mut().push(ViewAction::CancelRenameList);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        self.rename_text_node = Some(text_node);
        ui.window.focus_node(text_node, true);
    }

    pub fn end_rename_input(&mut self, ui: &mut UiContext<'_>) {
        if !self.rename_active {
            return;
        }
        self.rename_active = false;
        self.rename_text_node = None;
        ui.clear_children(self.rename_input_slot);
        let _ = ui
            .window
            .set_layout_style(self.rename_bar, rename_bar_layout(false));
    }

    pub fn clear_search_editor(&self, window: &mut Window) {
        window.clear_editor(self.search_text_node, false);
    }

    pub fn focus_search_editor(&self, window: &mut Window) {
        window.focus_node(self.search_text_node, true);
    }

    pub fn sync_tabs(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &WatchListEngine,
        force: bool,
    ) {
        let lists = engine.lists();
        let active_idx = engine.active_list_index();
        for (idx, slot) in self.tab_slots.iter_mut().enumerate() {
            let should_show = idx < lists.len();
            if slot.shown != should_show {
                slot.shown = should_show;
                let _ = window.set_layout_style(slot.root, tab_slot_layout(should_show));
                window.set_a11y_hidden(slot.root, !should_show);
                window.set_pointer_transparent(slot.root, !should_show);
            }
            if !should_show {
                continue;
            }
            let is_active = idx == active_idx;
            let name = lists[idx].display_name(lang);
            let label_changed = force || slot.last_label != name;
            let active_changed = force || slot.active != is_active;
            if active_changed {
                slot.active = is_active;
                let (bg, fg, ind_bg) = if is_active {
                    (
                        theme.palette.control_subtle,
                        theme.palette.text_primary,
                        theme.palette.accent,
                    )
                } else {
                    (
                        Color::TRANSPARENT,
                        theme.palette.text_muted,
                        Color::TRANSPARENT,
                    )
                };
                let _ = window.set_visual_style(
                    slot.root,
                    VisualStyle::default()
                        .with_background(bg)
                        .with_radius(theme.radius.control),
                );
                let _ = window.set_visual_style(
                    slot.indicator,
                    VisualStyle::default()
                        .with_background(ind_bg)
                        .with_radius(px(1.0)),
                );
                window.set_a11y_selected(slot.root, Some(is_active));
                window.set_text_content_paint_only(
                    slot.label,
                    TextContent::styled(
                        name.clone(),
                        micro_text_style(theme, fg, TextAlign::Center),
                    ),
                );
                slot.last_label = name.clone();
                window.set_a11y(slot.root, accesskit::Role::Tab, name, None);
            } else if label_changed {
                let fg = if is_active {
                    theme.palette.text_primary
                } else {
                    theme.palette.text_muted
                };
                slot.last_label = name.clone();
                window.set_text_content_paint_only(
                    slot.label,
                    TextContent::styled(
                        name.clone(),
                        micro_text_style(theme, fg, TextAlign::Center),
                    ),
                );
                window.set_a11y(slot.root, accesskit::Role::Tab, name, None);
            }
        }
        let can_add = lists.len() < MAX_WATCH_LISTS;
        window.set_pointer_transparent(self.new_list_btn, !can_add);
        window.set_motion_scalar(
            self.new_list_btn,
            PropertyKind::Opacity,
            if can_add { 1.0 } else { 0.35 },
        );
    }

    pub fn sync_filter_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &WatchListEngine,
        force: bool,
    ) {
        let has_query = !engine.search_query().is_empty();
        if force || self.clear_search_visible != has_query {
            self.clear_search_visible = has_query;
            let _ = window.set_visual_style(
                self.clear_search_btn,
                VisualStyle::default()
                    .with_radius(theme.radius.micro)
                    .with_opacity(if has_query { 1.0 } else { 0.0 }),
            );
            window.set_pointer_transparent(self.clear_search_btn, !has_query);
            window.set_a11y_hidden(self.clear_search_btn, !has_query);
        }

        let cur_pol = engine.polarity();
        if force || self.last_polarity != cur_pol {
            self.last_polarity = cur_pol;
            let labels = [
                lang.text("widget.watch_list.filter_all"),
                lang.text("widget.watch_list.filter_up"),
                lang.text("widget.watch_list.filter_down"),
            ];
            for (idx, &(pol, btn, lbl)) in self.polarity_btns.iter().enumerate() {
                let active = pol == cur_pol;
                let (bg, fg) = polarity_colors(theme, pol, active);
                let _ = window.set_visual_style(
                    btn,
                    VisualStyle::default()
                        .with_background(bg)
                        .with_radius(theme.radius.micro),
                );
                window.set_text_content_paint_only(
                    lbl,
                    TextContent::styled(
                        labels[idx].clone(),
                        micro_text_style(theme, fg, TextAlign::Center),
                    ),
                );
                window.set_a11y(btn, accesskit::Role::Button, labels[idx].clone(), None);
            }
        }

        let venue_text = match engine.venue_filter() {
            Some(v) => venue_display_name(v, lang),
            None => lang.text("widget.watch_list.filter_venue_all"),
        };
        if force || self.last_venue_text != venue_text {
            self.last_venue_text = venue_text.clone();
            let fg = if engine.venue_filter().is_some() {
                theme.palette.accent
            } else {
                theme.palette.text_secondary
            };
            window.set_text_content_paint_only(
                self.venue_label,
                TextContent::styled(
                    venue_text.clone(),
                    micro_text_style(theme, fg, TextAlign::Start),
                ),
            );
            window.set_a11y(
                self.venue_btn,
                accesskit::Role::ComboBox,
                venue_text.clone(),
                Some(venue_text),
            );
        }
    }

    pub fn sync_responsive_width(&mut self, window: &mut Window) -> bool {
        let w = window.node_screen_rect(self.body_root).size.width.value();
        let effective_w = if w > 1.0 {
            w
        } else {
            window.viewport().width.value()
        };
        let next = WidthTier::from_width(effective_w);
        if next == self.width_tier {
            return false;
        }
        self.width_tier = next;
        for hcol in &self.header_cols {
            let _ = window.set_layout_style(hcol.root, header_col_layout(hcol.col, next));
            window.set_a11y_hidden(hcol.root, !next.shows_column(hcol.col));
        }
        for slot in &self.rows {
            for col in WatchColumn::ALL {
                let _ = window.set_layout_style(slot.cells[col.index()], row_col_layout(col, next));
            }
        }
        true
    }

    pub fn sync_headers(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        active_window: ActiveMarketWindow,
        sort: Option<WatchListSort>,
        force: bool,
    ) {
        let (change_key, pct_key, vol_key, notional_key) = match active_window {
            ActiveMarketWindow::AllContinuous => (
                "widget.watch_list.change_24h",
                "widget.watch_list.change_percent_24h",
                "widget.watch_list.traded_quantity_24h",
                "widget.watch_list.traded_notional_24h",
            ),
            ActiveMarketWindow::AllUsSession => (
                "widget.watch_list.us.change",
                "widget.watch_list.us.change_percent",
                "widget.watch_list.us.traded_quantity",
                "widget.watch_list.us.traded_notional",
            ),
            ActiveMarketWindow::Mixed => (
                "widget.watch_list.change",
                "widget.watch_list.change_percent",
                "widget.watch_list.traded_quantity",
                "widget.watch_list.traded_notional",
            ),
        };
        let labels = [
            lang.text("common.instrument"),
            lang.text("widget.watch_list.sparkline"),
            lang.text("common.price"),
            lang.text(change_key),
            lang.text(pct_key),
            lang.text("widget.watch_list.range"),
            lang.text(vol_key),
            lang.text(notional_key),
        ];

        for (idx, hcol) in self.header_cols.iter_mut().enumerate() {
            let text = &labels[idx];
            let active_dir = sort
                .filter(|s| hcol.col.sort_column() == Some(s.column))
                .map(|s| s.direction);
            let hovered = hcol.col.sort_column().is_some() && hcol.hovered;
            let text_changed = force || &hcol.last_text != text;
            let sort_changed = force || hcol.last_sort != active_dir;
            let hover_changed = force || hcol.last_hovered != hovered;
            if text_changed || sort_changed || hover_changed {
                hcol.last_text = text.clone();
                hcol.last_sort = active_dir;
                hcol.last_hovered = hovered;
                let col_fg = if active_dir.is_some() || hovered {
                    theme.palette.text_primary
                } else {
                    theme.palette.text_muted
                };
                let align = header_text_align(hcol.col);
                window.set_text_content_paint_only(
                    hcol.label,
                    TextContent::styled(text.clone(), micro_text_style(theme, col_fg, align)),
                );
                if text_changed {
                    window.set_a11y(hcol.root, accesskit::Role::ColumnHeader, text.clone(), None);
                }
                if sort_changed {
                    if let Some(dir) = active_dir {
                        let icon_name = match dir {
                            SortDirection::Asc => IconName::SortAsc,
                            SortDirection::Desc => IconName::SortDesc,
                        };
                        Icon::new(icon_name)
                            .size(px(10.0))
                            .color(theme.palette.accent)
                            .update_node(window, hcol.sort_icon, theme.palette.accent);
                        let _ = window.set_visual_style(
                            hcol.sort_icon,
                            VisualStyle::default().with_opacity(1.0),
                        );
                    } else {
                        let _ = window.set_visual_style(
                            hcol.sort_icon,
                            VisualStyle::default().with_opacity(0.0),
                        );
                    }
                }
            }
        }
    }

    pub fn set_header_hovered(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        col: WatchColumn,
        hovered: bool,
        sort: Option<WatchListSort>,
    ) {
        if col.sort_column().is_none() {
            return;
        }
        let hcol = &mut self.header_cols[col.index()];
        hcol.hovered = hovered;
        if hcol.last_hovered == hovered {
            return;
        }
        hcol.last_hovered = hovered;
        let is_active = sort.is_some_and(|s| col.sort_column() == Some(s.column));
        let col_fg = if is_active || hovered {
            theme.palette.text_primary
        } else {
            theme.palette.text_muted
        };
        let align = header_text_align(col);
        window.set_text_content_paint_only(
            hcol.label,
            TextContent::styled(
                hcol.last_text.clone(),
                micro_text_style(theme, col_fg, align),
            ),
        );
    }

    pub fn compute_row_capacity(&self, window: &Window, theme: &Theme) -> usize {
        let logical_h = logical_row_height(theme);
        let dpr = window.scale().value().max(1.0);
        let row_phys_h = scale_logical_length(logical_h, dpr).max(1.0);
        let eff_row_h = row_phys_h / dpr;
        let slot_h = window.node_screen_rect(self.table_slot).size.height.value();
        if slot_h > 1.0 {
            let phys_h = (slot_h * dpr).round();
            return ((phys_h / row_phys_h).floor() as usize).max(1);
        }
        let vp_h = window.viewport().height.value();
        let pane_header = theme.density.header_height.value() + 1.0;
        let est = (vp_h - pane_header - FIXED_CHROME_PX).max(eff_row_h);
        ((est / eff_row_h).floor() as usize).max(1)
    }

    pub fn geometry_changed(&self, window: &Window, theme: &Theme) -> bool {
        let rect = window.node_screen_rect(self.table_slot);
        let eff_row_h = effective_row_height(window, theme);
        let logical_h = logical_row_height(theme);
        if !rects_close(rect, self.last_slot_rect)
            || (eff_row_h - self.last_eff_row_h).abs() > 0.01
            || (logical_h - self.last_logical_row_h).abs() > 0.01
        {
            return true;
        }
        if self.width_tier == WidthTier::UltraWide && self.visible_count > 0 {
            let ((sx, sw), (rx, rw)) = self.measure_ultrawide_col_spans(window, rect);
            if (sx - self.last_spark_col_x).abs() > 0.25
                || (sw - self.last_spark_col_w).abs() > 0.25
                || (rx - self.last_range_col_x).abs() > 0.25
                || (rw - self.last_range_col_w).abs() > 0.25
            {
                return true;
            }
        }
        false
    }

    fn measure_ultrawide_col_spans(
        &self,
        window: &Window,
        slot_rect: LogicalRect,
    ) -> ((f32, f32), (f32, f32)) {
        let measure = |col: WatchColumn| -> (f32, f32) {
            if let Some(first) = self.rows.first() {
                let r = window.node_screen_rect(first.cells[col.index()]);
                if r.size.width.value() > 1.0 {
                    return (
                        r.origin.x.value() - slot_rect.origin.x.value(),
                        r.size.width.value(),
                    );
                }
            }
            let hr = window.node_screen_rect(self.header_cols[col.index()].root);
            if hr.size.width.value() > 1.0 {
                return (
                    hr.origin.x.value() - slot_rect.origin.x.value(),
                    hr.size.width.value(),
                );
            }
            (0.0, 0.0)
        };
        (
            measure(WatchColumn::Sparkline),
            measure(WatchColumn::RangeBar),
        )
    }

    pub fn slot_from_point(
        &self,
        window: &Window,
        theme: &Theme,
        pt: LogicalPoint,
    ) -> Option<usize> {
        if self.visible_count == 0 {
            return None;
        }
        let rect = window.node_screen_rect(self.table_slot);
        if rect.size.width.value() <= 1.0 || rect.size.height.value() <= 1.0 {
            return None;
        }
        let rel_x = pt.x.value() - rect.origin.x.value();
        let rel_y = pt.y.value() - rect.origin.y.value();
        if rel_x < 0.0
            || rel_x >= rect.size.width.value()
            || rel_y < 0.0
            || rel_y >= rect.size.height.value()
        {
            return None;
        }
        let eff_h = effective_row_height(window, theme).max(1.0);
        let slot = (rel_y / eff_h).floor() as usize;
        (slot < self.visible_count).then_some(slot)
    }

    pub fn row_screen_rect(
        &self,
        window: &Window,
        theme: &Theme,
        visible_slot: usize,
    ) -> Option<LogicalRect> {
        let slot_rect = window.node_screen_rect(self.table_slot);
        if slot_rect.size.width.value() <= 1.0 || slot_rect.size.height.value() <= 1.0 {
            return None;
        }
        let eff_h = effective_row_height(window, theme);
        let (y, h) = row_vertical_span(
            window,
            self.rows.get(visible_slot).map(|r| r.row_node),
            slot_rect,
            eff_h,
            visible_slot,
        );
        Some(LogicalRect::new(
            slot_rect.origin.x,
            px(y),
            slot_rect.size.width,
            px(h),
        ))
    }

    pub fn sync_rows(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &WatchListEngine,
        flash: &mut WatchListFlashTracker,
        candidates: &[FlashCandidate],
        opts: RowSyncOptions,
    ) {
        let RowSyncOptions {
            scroll_offset,
            cap,
            allow_flash,
            force_styles,
        } = opts;
        let theme = ui.theme.clone();
        let logical_h = logical_row_height(&theme);
        let eff_row_h = effective_row_height(ui.window, &theme);
        let hairline = snap_hairline_px(1.0, ui.window.scale().value().max(1.0));
        let slot_rect = ui.window.node_screen_rect(self.table_slot);
        let has_rect = slot_rect.size.width.value() > 1.0 && slot_rect.size.height.value() > 1.0;

        self.last_slot_rect = slot_rect;
        self.last_eff_row_h = eff_row_h;
        self.last_logical_row_h = logical_h;
        self.sync_overlay_heights(ui.window, eff_row_h, hairline);

        let target_slots = cap.max(1);
        while self.rows.len() < target_slots {
            let slot_idx = self.rows.len();
            let dom = mount_row_slot(
                ui,
                self.backdrop_layer,
                self.rows_layer,
                slot_idx,
                logical_h,
                eff_row_h,
                self.width_tier,
            );
            self.rows.push(dom);
        }

        let projected = engine.projected();
        let start = scroll_offset.min(projected.len());
        let end = (start + target_slots).min(projected.len());
        let slice = &projected[start..end];
        self.visible_count = slice.len();

        let empty_text = if projected.is_empty() {
            if engine.has_active_filter() && !engine.active_list().entries.is_empty() {
                Some(lang.text("widget.watch_list.no_matches"))
            } else {
                Some(lang.text("common.no_data"))
            }
        } else {
            None
        };
        match empty_text {
            Some(msg) => {
                if !self.empty_notice_shown || force_styles || self.last_empty_notice != msg {
                    self.empty_notice_shown = true;
                    self.last_empty_notice = msg.clone();
                    ui.window.set_text_content_paint_only(
                        self.empty_notice,
                        TextContent::styled(
                            msg,
                            meta_text_style(&theme, theme.palette.text_muted, TextAlign::Center),
                        ),
                    );
                    ui.window.set_a11y_hidden(self.empty_notice, false);
                }
            }
            None => {
                if self.empty_notice_shown {
                    self.empty_notice_shown = false;
                    self.last_empty_notice = SmolStr::new_static("");
                    ui.window.set_text_paint_only(self.empty_notice, "");
                    ui.window.set_a11y_hidden(self.empty_notice, true);
                }
            }
        }

        self.prev_keys_scratch.clear();
        for slot in self.rows.iter().take(slice.len()) {
            self.prev_keys_scratch.push(slot.bound_id.map(|id| id.0));
        }
        self.visible_keys_scratch.clear();
        for &id in slice {
            self.visible_keys_scratch.push(id.0);
        }

        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();
        let now_s = ui.window.clock_s();
        flash.reconcile(
            &self.visible_keys_scratch,
            &self.prev_keys_scratch,
            candidates,
            FlashReconcileFlags {
                now_s,
                allow_trigger: allow_flash,
                reduce_motion,
            },
            &mut self.flash_actions_scratch,
        );

        let highlighted = engine.highlighted();
        let mut selected_slot: Option<usize> = None;

        for (slot_idx, &id) in slice.iter().enumerate() {
            let Some(entry) = engine.entry(id) else {
                continue;
            };
            let is_selected = highlighted == Some(id);
            if is_selected {
                selected_slot = Some(slot_idx);
            }
            let is_pinned = engine.is_pinned_in_active(id);
            let flash_action = self
                .flash_actions_scratch
                .get(slot_idx)
                .copied()
                .unwrap_or(SlotFlashAction::EnsureOff);
            let slot = &mut self.rows[slot_idx];
            sync_row_slot(
                ui.window,
                &theme,
                slot,
                slot_idx,
                entry,
                is_selected,
                is_pinned,
                self.width_tier,
                slot_rect,
                eff_row_h,
                has_rect,
                flash_action,
                force_styles,
            );
        }

        for slot in self.rows.iter_mut().skip(slice.len()) {
            deactivate_row_slot(ui.window, slot);
        }

        self.sync_table_chart_canvas(
            ui.window,
            &theme,
            engine,
            slice,
            slot_rect,
            eff_row_h,
            has_rect,
            force_styles,
        );

        if let Some(sel_idx) = selected_slot
            && has_rect
        {
            let (row_y, _row_h) = row_vertical_span(
                ui.window,
                self.rows.get(sel_idx).map(|r| r.row_node),
                slot_rect,
                eff_row_h,
                sel_idx,
            );
            let local_y = row_y - slot_rect.origin.y.value();
            if !self.selected_visible || (self.last_selected_local_y - local_y).abs() > 0.25 {
                self.last_selected_local_y = local_y;
                ui.window
                    .set_motion_scalar(self.selected_veil, PropertyKind::TranslateY, local_y);
                ui.window.set_motion_scalar(
                    self.selected_accent,
                    PropertyKind::TranslateY,
                    local_y,
                );
            }
            if !self.selected_visible {
                ui.window
                    .set_motion_scalar(self.selected_veil, PropertyKind::Opacity, 1.0);
                ui.window
                    .set_motion_scalar(self.selected_accent, PropertyKind::Opacity, 1.0);
                self.selected_visible = true;
            }
        } else if self.selected_visible {
            self.selected_visible = false;
            ui.window
                .set_motion_scalar(self.selected_veil, PropertyKind::Opacity, 0.0);
            ui.window
                .set_motion_scalar(self.selected_accent, PropertyKind::Opacity, 0.0);
        }
    }

    fn sync_overlay_heights(&mut self, window: &mut Window, eff_row_h: f32, hairline: f32) {
        let row_h_changed = (self.last_overlay_row_h - eff_row_h).abs() > 0.01;
        let hairline_changed = (self.last_overlay_hairline - hairline).abs() > 0.01;
        if !row_h_changed && !hairline_changed {
            return;
        }
        if row_h_changed {
            self.last_overlay_row_h = eff_row_h;
            let _ =
                window.set_layout_style(self.selected_veil, row_overlay_layout(None, eff_row_h));
            let _ = window.set_layout_style(
                self.selected_accent,
                row_overlay_layout(Some(SELECTED_ACCENT_W_PX), eff_row_h),
            );
            let _ = window.set_layout_style(self.hover_veil, row_overlay_layout(None, eff_row_h));
            for slot in &self.rows {
                let _ =
                    window.set_layout_style(slot.flash_bar, row_overlay_layout(None, eff_row_h));
            }
            let _ = window
                .set_layout_style(self.hover_drag.handle, hover_drag_handle_layout(eff_row_h));
            let _ = window.set_layout_style(
                self.hover_actions.cluster,
                hover_action_cluster_layout(eff_row_h),
            );
        }
        if hairline_changed {
            self.last_overlay_hairline = hairline;
            let _ = window.set_layout_style(self.hover_edge, row_overlay_layout(None, hairline));
        }
    }

    pub fn sync_hover_overlays(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &WatchListEngine,
        target: Option<HoverRowTarget>,
        dragging: bool,
    ) {
        let Some(t) = target.filter(|t| !dragging && t.visible_slot < self.visible_count) else {
            self.hide_hover_overlays(window);
            return;
        };
        let Some(entry) = engine.entry(t.id) else {
            self.hide_hover_overlays(window);
            return;
        };
        let slot_rect = window.node_screen_rect(self.table_slot);
        if slot_rect.size.width.value() <= 1.0 || slot_rect.size.height.value() <= 1.0 {
            self.hide_hover_overlays(window);
            return;
        }
        let eff_h = effective_row_height(window, theme);
        let hairline = snap_hairline_px(1.0, window.scale().value().max(1.0));
        self.sync_overlay_heights(window, eff_h, hairline);
        let (row_y, row_h) = row_vertical_span(
            window,
            self.rows.get(t.visible_slot).map(|r| r.row_node),
            slot_rect,
            eff_h,
            t.visible_slot,
        );
        let local_y = row_y - slot_rect.origin.y.value();
        let edge_y = local_y + row_h - hairline;

        if !self.hover_visible || (self.last_hover_local_y - local_y).abs() > 0.25 {
            self.last_hover_local_y = local_y;
            window.set_motion_scalar(self.hover_veil, PropertyKind::TranslateY, local_y);
        }
        if !self.hover_visible || (self.last_hover_edge_y - edge_y).abs() > 0.25 {
            self.last_hover_edge_y = edge_y;
            window.set_motion_scalar(self.hover_edge, PropertyKind::TranslateY, edge_y);
        }
        if !self.hover_visible {
            window.set_motion_scalar(self.hover_veil, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.hover_edge, PropertyKind::Opacity, 1.0);
            self.hover_visible = true;
        }

        let show_drag = engine.can_drag_reorder();
        if show_drag {
            if !self.hover_drag.visible || (self.hover_drag.last_y - local_y).abs() > 0.25 {
                self.hover_drag.last_y = local_y;
                window.set_motion_scalar(self.hover_drag.handle, PropertyKind::TranslateX, 2.0);
                window.set_motion_scalar(self.hover_drag.handle, PropertyKind::TranslateY, local_y);
            }
            if !self.hover_drag.visible {
                self.hover_drag.visible = true;
                let _ = window.set_visual_style(
                    self.hover_drag.handle,
                    VisualStyle::default().with_opacity(1.0),
                );
                window.set_pointer_transparent(self.hover_drag.handle, false);
                window.set_a11y_hidden(self.hover_drag.handle, false);
            }
        } else if self.hover_drag.visible {
            self.hover_drag.visible = false;
            let _ = window.set_visual_style(
                self.hover_drag.handle,
                VisualStyle::default().with_opacity(0.0),
            );
            window.set_pointer_transparent(self.hover_drag.handle, true);
            window.set_a11y_hidden(self.hover_drag.handle, true);
        }

        if !self.hover_actions.visible || (self.hover_actions.last_y - local_y).abs() > 0.25 {
            self.hover_actions.last_y = local_y;
            window.set_motion_scalar(
                self.hover_actions.cluster,
                PropertyKind::TranslateY,
                local_y,
            );
        }

        let is_pinned = engine.is_pinned_in_active(t.id);
        let show_retry = entry.route_loaded && entry.health.is_failed();
        let sym_changed = self.hover_actions.last_symbol != entry.instrument_label;

        if !self.hover_actions.visible || self.hover_actions.last_pinned != is_pinned || sym_changed
        {
            self.hover_actions.last_pinned = is_pinned;
            let (pin_icon_name, pin_color) = if is_pinned {
                (IconName::PinSlash, theme.palette.accent)
            } else {
                (IconName::Pin, theme.palette.text_secondary)
            };
            Icon::new(pin_icon_name)
                .size(px(11.0))
                .color(pin_color)
                .update_node(window, self.hover_actions.pin_icon, pin_color);
            let pin_key = if is_pinned {
                "widget.watch_list.unpin"
            } else {
                "widget.watch_list.pin"
            };
            let pin_label = format_smolstr!("{} {}", lang.text(pin_key), entry.instrument_label);
            window.set_a11y(
                self.hover_actions.pin_btn,
                accesskit::Role::Button,
                pin_label,
                None,
            );
        }

        if !self.hover_actions.visible
            || self.hover_actions.retry_visible != show_retry
            || sym_changed
        {
            self.hover_actions.retry_visible = show_retry;
            let _ = window.set_visual_style(
                self.hover_actions.retry_btn,
                hover_action_pill_visual(theme).with_opacity(if show_retry { 1.0 } else { 0.0 }),
            );
            window.set_pointer_transparent(self.hover_actions.retry_btn, !show_retry);
            window.set_a11y_hidden(self.hover_actions.retry_btn, !show_retry);
            if show_retry {
                let retry_label =
                    format_smolstr!("{} {}", lang.text("common.retry"), entry.instrument_label);
                window.set_a11y(
                    self.hover_actions.retry_btn,
                    accesskit::Role::Button,
                    retry_label,
                    None,
                );
            }
        }

        if !self.hover_actions.visible || sym_changed {
            self.hover_actions.last_symbol = entry.instrument_label.clone();
            let rm_label = format_smolstr!(
                "{} {}",
                lang.text("widget.watch_list.remove"),
                entry.instrument_label
            );
            window.set_a11y(
                self.hover_actions.remove_btn,
                accesskit::Role::Button,
                rm_label,
                None,
            );
        }

        if !self.hover_actions.visible {
            self.hover_actions.visible = true;
            let _ = window.set_visual_style(
                self.hover_actions.cluster,
                VisualStyle::default().with_opacity(1.0),
            );
            window.set_pointer_transparent(self.hover_actions.pin_btn, false);
            window.set_pointer_transparent(self.hover_actions.remove_btn, false);
            window.set_a11y_hidden(self.hover_actions.pin_btn, false);
            window.set_a11y_hidden(self.hover_actions.remove_btn, false);
        }
    }

    pub fn hide_hover_overlays(&mut self, window: &mut Window) {
        if self.hover_visible {
            self.hover_visible = false;
            window.set_motion_scalar(self.hover_veil, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.hover_edge, PropertyKind::Opacity, 0.0);
        }
        if self.hover_drag.visible {
            self.hover_drag.visible = false;
            let _ = window.set_visual_style(
                self.hover_drag.handle,
                VisualStyle::default().with_opacity(0.0),
            );
            window.set_pointer_transparent(self.hover_drag.handle, true);
            window.set_a11y_hidden(self.hover_drag.handle, true);
        }
        if self.hover_actions.visible {
            self.hover_actions.visible = false;
            self.hover_actions.retry_visible = false;
            let _ = window.set_visual_style(
                self.hover_actions.cluster,
                VisualStyle::default().with_opacity(0.0),
            );
            window.set_pointer_transparent(self.hover_actions.retry_btn, true);
            window.set_pointer_transparent(self.hover_actions.pin_btn, true);
            window.set_pointer_transparent(self.hover_actions.remove_btn, true);
            window.set_a11y_hidden(self.hover_actions.retry_btn, true);
            window.set_a11y_hidden(self.hover_actions.pin_btn, true);
            window.set_a11y_hidden(self.hover_actions.remove_btn, true);
        }
    }

    pub fn sync_drag_indicator(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        target_visible_slot: Option<usize>,
    ) {
        let Some(slot_idx) = target_visible_slot else {
            if self.drag_indicator_visible {
                self.drag_indicator_visible = false;
                window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 0.0);
            }
            return;
        };
        let slot_rect = window.node_screen_rect(self.table_slot);
        if slot_rect.size.width.value() <= 1.0 {
            return;
        }
        let eff_h = effective_row_height(window, theme);
        let local_y = (slot_idx as f32) * eff_h;
        window.set_motion_scalar(self.drag_indicator, PropertyKind::TranslateY, local_y);
        window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 1.0);
        self.drag_indicator_visible = true;
    }

    pub fn sync_footer(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        stats: BreadthStats,
        snap: bool,
        force: bool,
    ) {
        let up_text = format_smolstr!("↑{}", stats.up);
        let down_text = format_smolstr!("↓{}", stats.down);
        let cap_text = format_smolstr!(
            "{} · {}/{}",
            stats.active_count,
            stats.unique_count,
            MAX_WATCH_LIST_ENTRIES
        );

        if force || self.last_up_text != up_text {
            self.last_up_text = up_text.clone();
            window.set_text_content_paint_only(
                self.breadth_up_label,
                TextContent::styled(
                    up_text,
                    numeric_micro_style(theme, theme.palette.market_up, TextAlign::Start),
                ),
            );
        }
        if force || self.last_down_text != down_text {
            self.last_down_text = down_text.clone();
            window.set_text_content_paint_only(
                self.breadth_down_label,
                TextContent::styled(
                    down_text,
                    numeric_micro_style(theme, theme.palette.market_down, TextAlign::End),
                ),
            );
        }
        if force || self.last_capacity_text != cap_text {
            self.last_capacity_text = cap_text.clone();
            window.set_text_content_paint_only(
                self.capacity_label,
                TextContent::styled(
                    cap_text,
                    numeric_micro_style(theme, theme.palette.text_muted, TextAlign::End),
                ),
            );
        }

        let show_retry_all = stats.failed > 0;
        if show_retry_all {
            let txt = t!(
                lang.translate(),
                "widget.watch_list.retry_all_failed",
                count = stats.failed
            );
            if force || !self.retry_all_visible || self.last_retry_all_text != txt {
                self.retry_all_visible = true;
                self.last_retry_all_text = txt.clone();
                let _ = window.set_visual_style(self.retry_all_btn, retry_all_visual(theme, true));
                window.set_text_content_paint_only(
                    self.retry_all_label,
                    TextContent::styled(
                        txt.clone(),
                        micro_text_style(theme, theme.palette.danger, TextAlign::Center),
                    ),
                );
                window.set_a11y(self.retry_all_btn, accesskit::Role::Button, txt, None);
                window.set_pointer_transparent(self.retry_all_btn, false);
                window.set_a11y_hidden(self.retry_all_btn, false);
            }
        } else if self.retry_all_visible {
            self.retry_all_visible = false;
            self.last_retry_all_text = SmolStr::new_static("");
            let _ = window.set_visual_style(self.retry_all_btn, retry_all_visual(theme, false));
            window.set_pointer_transparent(self.retry_all_btn, true);
            window.set_a11y_hidden(self.retry_all_btn, true);
            window.set_text_paint_only(self.retry_all_label, "");
        }

        let track_rect = window.node_screen_rect(self.breadth_track);
        let tw = track_rect.size.width.value();
        let th = track_rect.size.height.value();
        if tw <= 1.0 || th <= 1.0 {
            window.set_motion_scalar(self.breadth_up_bar, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.breadth_down_bar, PropertyKind::Opacity, 0.0);
            self.breadth_initialized = false;
            return;
        }
        let (up_r, _flat_r, down_r) = stats.ratios();
        let up_w = (tw * up_r).clamp(0.0, tw);
        let down_w = (tw * down_r).clamp(0.0, tw);
        let down_x = track_rect.origin.x.value() + (tw - down_w);
        let y = track_rect.origin.y.value();
        let reduce_motion = theme.config.reduce_motion || window.reduce_motion();

        window.set_motion_scalar(
            self.breadth_up_bar,
            PropertyKind::RectX,
            track_rect.origin.x.value(),
        );
        window.set_motion_scalar(self.breadth_up_bar, PropertyKind::RectY, y);
        window.set_motion_scalar(self.breadth_up_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(
            self.breadth_up_bar,
            PropertyKind::Opacity,
            if up_w > 0.25 { 1.0 } else { 0.0 },
        );

        window.set_motion_scalar(self.breadth_down_bar, PropertyKind::RectY, y);
        window.set_motion_scalar(self.breadth_down_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(
            self.breadth_down_bar,
            PropertyKind::Opacity,
            if down_w > 0.25 { 1.0 } else { 0.0 },
        );

        if snap || reduce_motion || !self.breadth_initialized {
            window.clear_motion_property(self.breadth_up_bar, PropertyKind::RectW);
            window.clear_motion_property(self.breadth_down_bar, PropertyKind::RectX);
            window.clear_motion_property(self.breadth_down_bar, PropertyKind::RectW);
            window.set_motion_scalar(self.breadth_up_bar, PropertyKind::RectW, up_w);
            window.set_motion_scalar(self.breadth_down_bar, PropertyKind::RectX, down_x);
            window.set_motion_scalar(self.breadth_down_bar, PropertyKind::RectW, down_w);
            self.breadth_initialized = true;
            self.breadth_up_w = up_w;
            self.breadth_down_x = down_x;
            self.breadth_down_w = down_w;
            return;
        }

        let curve = pixel_spring(BREADTH_SPRING_STIFFNESS);
        if (up_w - self.breadth_up_w).abs() > 0.25 {
            window.animate_scalar(
                Some(self.breadth_up_bar),
                PropertyKind::RectW,
                self.breadth_up_w,
                up_w,
                curve,
                0.0,
            );
            self.breadth_up_w = up_w;
        }
        if (down_x - self.breadth_down_x).abs() > 0.25 {
            window.animate_scalar(
                Some(self.breadth_down_bar),
                PropertyKind::RectX,
                self.breadth_down_x,
                down_x,
                curve,
                0.0,
            );
            self.breadth_down_x = down_x;
        }
        if (down_w - self.breadth_down_w).abs() > 0.25 {
            window.animate_scalar(
                Some(self.breadth_down_bar),
                PropertyKind::RectW,
                self.breadth_down_w,
                down_w,
                curve,
                0.0,
            );
            self.breadth_down_w = down_w;
        }
    }

    pub fn open_row_context_menu(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &WatchListEngine,
        id: UniverseId,
        pos: LogicalPoint,
    ) {
        self.close_popup(ui.window);
        let Some(entry) = engine.entry(id) else {
            return;
        };
        let is_pinned = engine.is_pinned_in_active(id);
        let active_idx = engine.active_list_index();
        let lists = engine.lists();

        let mut items: Vec<(IconName, SmolStr, bool, ViewAction)> = Vec::new();
        items.push((
            if is_pinned {
                IconName::PinSlash
            } else {
                IconName::Pin
            },
            lang.text(if is_pinned {
                "widget.watch_list.unpin"
            } else {
                "widget.watch_list.pin"
            }),
            false,
            ViewAction::ContextPin(id),
        ));
        items.push((
            IconName::Copy,
            lang.text("widget.watch_list.copy_symbol"),
            false,
            ViewAction::ContextCopySymbol(id),
        ));
        if entry.route_loaded && entry.health.is_failed() {
            items.push((
                IconName::Refresh,
                lang.text("common.retry"),
                false,
                ViewAction::ContextRetry(id),
            ));
        }
        for (idx, list) in lists.iter().enumerate() {
            if idx == active_idx {
                continue;
            }
            let target_name = list.display_name(lang);
            items.push((
                IconName::ArrowRightOrLink(),
                format_smolstr!("{} · {target_name}", lang.text("widget.watch_list.move_to")),
                false,
                ViewAction::ContextMoveTo(id, idx),
            ));
            if !list.entries.contains(&id) {
                items.push((
                    IconName::Plus,
                    format_smolstr!("{} · {target_name}", lang.text("widget.watch_list.copy_to")),
                    false,
                    ViewAction::ContextCopyTo(id, idx),
                ));
            }
        }
        items.push((
            IconName::Close,
            lang.text("widget.watch_list.remove_from_list"),
            true,
            ViewAction::ContextRemoveActive(id),
        ));
        if lists.len() > 1 {
            items.push((
                IconName::Trash,
                lang.text("widget.watch_list.remove_from_all"),
                true,
                ViewAction::ContextRemoveAll(id),
            ));
        }

        self.mount_menu_popup(ui, pos, items);
    }

    pub fn open_tab_context_menu(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        list_idx: usize,
        can_delete: bool,
        pos: LogicalPoint,
    ) {
        self.close_popup(ui.window);
        let mut items = vec![(
            IconName::Sliders,
            lang.text("widget.watch_list.rename_list"),
            false,
            ViewAction::BeginRenameList(list_idx),
        )];
        if can_delete {
            items.push((
                IconName::Trash,
                lang.text("widget.watch_list.delete_list"),
                true,
                ViewAction::DeleteList(list_idx),
            ));
        }
        self.mount_menu_popup(ui, pos, items);
    }

    pub fn open_venue_filter_menu(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &WatchListEngine,
    ) {
        self.close_popup(ui.window);
        let btn_rect = ui.window.node_screen_rect(self.venue_btn);
        let pos = LogicalPoint::new(
            btn_rect.origin.x,
            px(btn_rect.origin.y.value() + btn_rect.size.height.value()),
        );
        let mut items = vec![(
            IconName::Globe,
            lang.text("widget.watch_list.filter_venue_all"),
            false,
            ViewAction::SetVenueFilter(None),
        )];
        for &venue in engine.available_venues() {
            items.push((
                crate::format::venue_brand_icon(venue),
                venue_display_name(venue, lang),
                false,
                ViewAction::SetVenueFilter(Some(venue)),
            ));
        }
        self.mount_menu_popup(ui, pos, items);
    }

    fn mount_menu_popup(
        &mut self,
        ui: &mut UiContext<'_>,
        anchor_pos: LogicalPoint,
        items: Vec<(IconName, SmolStr, bool, ViewAction)>,
    ) {
        let win_root = ui.root();
        let theme = ui.theme.clone();
        let menu_w = 188.0;
        let item_h = 24.0;
        let menu_h = (items.len() as f32) * item_h + 8.0;
        let placement = PopupPlacement {
            anchor: LogicalRect::new(anchor_pos.x, anchor_pos.y, px(1.0), px(1.0)),
            side: PopupSide::Bottom,
            align: PopupAlign::Start,
            offset: 2.0,
            margin: 6.0,
        };
        let origin = placement.compute_origin(
            LogicalSize::new(px(menu_w), px(menu_h)),
            ui.window.viewport(),
        );

        let root = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .absolute()
                    .inset_xy(origin.x, origin.y)
                    .width(px(menu_w))
                    .padding(LogicalEdges::all(px(4.0)))
                    .gap(px(0.0), px(1.0))
                    .overflow_hidden(),
            )
            .z_index(POPUP_Z_INDEX)
            .mount(ui, win_root);
        ui.set_a11y(root, accesskit::Role::Menu, "watch list menu", None);
        ui.set_popup_root(root, true);

        for (icon, label, danger, action) in items {
            let fg = if danger {
                theme.palette.danger
            } else {
                theme.palette.text_primary
            };
            let item_btn = ui.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(item_h))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .gap(px(6.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default().with_radius(theme.radius.micro),
            );
            ui.set_a11y(item_btn, accesskit::Role::MenuItem, label.clone(), None);
            ui.set_focusable(item_btn, FocusPolicy::TabStop);
            ui.set_cursor(item_btn, Cursor::Pointer);
            attach_button_motion(ui, item_btn, Color::TRANSPARENT, None, false);

            let ic = Icon::new(icon)
                .size(px(12.0))
                .color(if danger {
                    theme.palette.danger
                } else {
                    theme.palette.text_secondary
                })
                .mount(ui, item_btn);
            ui.window.set_pointer_transparent(ic, true);
            let txt = ui.mount_text_styled(
                item_btn,
                label,
                micro_text_style(&theme, fg, TextAlign::Start),
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0))
                    .overflow_hidden(),
            );
            ui.window.set_pointer_transparent(txt, true);

            let q = Rc::clone(&self.actions);
            wire_click_handler(ui, item_btn, false, move || {
                q.borrow_mut().push(action.clone());
            });
        }

        let q_dismiss = Rc::clone(&self.actions);
        let popup_id = ui.window.open_popup(
            root,
            PopupKind::Popover,
            Some(placement),
            Some(Box::new(move |_id, _win| {
                q_dismiss.borrow_mut().push(ViewAction::PopupDismissed);
            })),
        );
        self.active_popup = Some(ActivePopupDom { popup_id, root });
    }

    pub fn close_popup(&mut self, window: &mut Window) {
        if let Some(pop) = self.active_popup.take() {
            let _ = window.discard_popup(pop.popup_id);
            if window.is_alive(pop.root) {
                window.remove_node(pop.root);
            }
        }
    }

    pub fn handle_popup_dismissed(&mut self, window: &mut Window) {
        if let Some(pop) = self.active_popup.take()
            && window.is_alive(pop.root)
        {
            window.remove_node(pop.root);
        }
    }

    pub fn apply_theme_and_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &WatchListEngine,
    ) {
        let theme = ui.theme.clone();
        let p = theme.palette;
        ui.set_a11y(
            self.body_root,
            accesskit::Role::Grid,
            lang.text("widget.watch_list.table"),
            None,
        );
        ui.set_a11y(
            self.tab_scroll,
            accesskit::Role::TabList,
            lang.text("widget.names.watch_list"),
            None,
        );
        ui.set_visual_style(self.tab_bar, theme.surface_visual(SurfaceRole::FlatRow));
        ui.set_visual_style(self.filter_bar, theme.surface_visual(SurfaceRole::FlatRow));
        ui.set_visual_style(self.footer_bar, theme.surface_visual(SurfaceRole::FlatRow));
        for div in [
            self.tab_divider,
            self.filter_divider,
            self.header_divider,
            self.footer_divider,
        ] {
            ui.set_visual_style(div, VisualStyle::default().with_background(p.divider));
        }
        Icon::new(IconName::Plus)
            .size(px(12.0))
            .color(p.text_secondary)
            .update_node(ui.window, self.new_list_icon, p.text_secondary);
        ui.set_a11y(
            self.new_list_btn,
            accesskit::Role::Button,
            lang.text("widget.watch_list.new_list"),
            None,
        );
        ui.window.set_tooltip(
            self.new_list_btn,
            Some(lang.text("widget.watch_list.new_list")),
        );
        ui.set_visual_style(
            self.selected_veil,
            VisualStyle::default().with_background(p.accent_soft),
        );
        ui.set_visual_style(
            self.selected_accent,
            VisualStyle::default().with_background(p.accent),
        );
        ui.set_visual_style(
            self.hover_edge,
            VisualStyle::default().with_background(p.accent.with_opacity(HOVER_EDGE_OPACITY)),
        );
        ui.set_visual_style(
            self.drag_indicator,
            VisualStyle::default().with_background(p.accent),
        );
        ui.set_visual_style(
            self.breadth_track,
            VisualStyle::default()
                .with_background(p.divider)
                .with_radius(px(2.5)),
        );
        ui.set_visual_style(
            self.breadth_up_bar,
            VisualStyle::default()
                .with_background(p.market_up)
                .with_radius(px(2.5)),
        );
        ui.set_visual_style(
            self.breadth_down_bar,
            VisualStyle::default()
                .with_background(p.market_down)
                .with_radius(px(2.5)),
        );
        ui.set_a11y(
            self.footer_bar,
            accesskit::Role::Meter,
            lang.text("widget.watch_list.breadth_summary"),
            None,
        );
        Icon::new(IconName::DotsSixVertical)
            .size(px(11.0))
            .color(p.text_muted)
            .update_node(ui.window, self.hover_drag.icon, p.text_muted);
        Icon::new(IconName::Refresh)
            .size(px(11.0))
            .color(p.warning)
            .update_node(ui.window, self.hover_actions.retry_icon, p.warning);
        Icon::new(IconName::Close)
            .size(px(11.0))
            .color(p.text_secondary)
            .update_node(ui.window, self.hover_actions.remove_icon, p.text_secondary);
        let (pin_icon_name, pin_color) = if self.hover_actions.last_pinned {
            (IconName::PinSlash, p.accent)
        } else {
            (IconName::Pin, p.text_secondary)
        };
        Icon::new(pin_icon_name)
            .size(px(11.0))
            .color(pin_color)
            .update_node(ui.window, self.hover_actions.pin_icon, pin_color);

        let hdr_state = header_hover_state_style(&theme);
        for hcol in &self.header_cols {
            if hcol.col.sort_column().is_some() {
                ui.window.set_state_style(hcol.root, hdr_state.clone());
            }
        }

        let pill_vis = hover_action_pill_visual(&theme);
        let _ = ui.window.set_visual_style(
            self.hover_actions.retry_btn,
            pill_vis
                .clone()
                .with_opacity(if self.hover_actions.retry_visible {
                    1.0
                } else {
                    0.0
                }),
        );
        let _ = ui
            .window
            .set_visual_style(self.hover_actions.pin_btn, pill_vis.clone());
        let _ = ui
            .window
            .set_visual_style(self.hover_actions.remove_btn, pill_vis);

        let row_h = logical_row_height(&theme);
        let eff_row_h = effective_row_height(ui.window, &theme);
        let hairline = snap_hairline_px(1.0, ui.window.scale().value().max(1.0));
        self.sync_overlay_heights(ui.window, eff_row_h, hairline);
        for slot in &mut self.rows {
            let _ = ui
                .window
                .set_layout_style(slot.row_node, row_bar_layout(row_h));
            Icon::new(IconName::Pin)
                .size(px(PIN_ICON_SIZE_PX))
                .color(p.accent)
                .update_node(ui.window, slot.pin_icon, p.accent);
            slot.last_flash_up = None;
            slot.last_price_dir = None;
            slot.last_health_kind = u8::MAX;
        }
        self.last_chart_sig = None;
        self.sync_tabs(ui.window, &theme, lang, engine, true);
        self.sync_filter_bar(ui.window, &theme, lang, engine, true);
        self.sync_headers(
            ui.window,
            &theme,
            lang,
            engine.active_window(),
            engine.active_list().sort,
            true,
        );
        self.sync_footer(ui.window, &theme, lang, engine.breadth(), true, true);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.close_popup(window);
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_table_chart_canvas(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        engine: &WatchListEngine,
        slice: &[UniverseId],
        slot_rect: LogicalRect,
        eff_row_h: f32,
        has_rect: bool,
        force: bool,
    ) {
        if self.width_tier != WidthTier::UltraWide || !has_rect || slice.is_empty() {
            self.last_spark_col_x = 0.0;
            self.last_spark_col_w = 0.0;
            self.last_range_col_x = 0.0;
            self.last_range_col_w = 0.0;
            if self.chart_has_content {
                window.set_chart(self.table_chart_canvas, ChartContent::new());
                self.chart_has_content = false;
            }
            self.last_chart_sig = None;
            return;
        }

        let ((spark_col_x, spark_col_w), (range_col_x, range_col_w)) =
            self.measure_ultrawide_col_spans(window, slot_rect);
        self.last_spark_col_x = spark_col_x;
        self.last_spark_col_w = spark_col_w;
        self.last_range_col_x = range_col_x;
        self.last_range_col_w = range_col_w;

        if spark_col_w <= 1.0 && range_col_w <= 1.0 {
            if self.chart_has_content {
                window.set_chart(self.table_chart_canvas, ChartContent::new());
                self.chart_has_content = false;
            }
            self.last_chart_sig = None;
            return;
        }

        let p = theme.palette;
        let mut sig = 0xcbf2_9ce4_8422_2325_u64;
        sig = hash_u64(sig, (spark_col_x * 4.0).round() as i64 as u64);
        sig = hash_u64(sig, (spark_col_w * 4.0).round() as i64 as u64);
        sig = hash_u64(sig, (range_col_x * 4.0).round() as i64 as u64);
        sig = hash_u64(sig, (range_col_w * 4.0).round() as i64 as u64);
        sig = hash_u64(sig, (eff_row_h * 4.0).round() as i64 as u64);
        sig = hash_color(sig, p.market_up);
        sig = hash_color(sig, p.market_down);
        sig = hash_color(sig, p.text_secondary);
        sig = hash_color(sig, p.text_muted);
        sig = hash_color(sig, p.text_primary);
        sig = hash_color(sig, p.divider);

        for (slot_idx, &id) in slice.iter().enumerate() {
            let Some(entry) = engine.entry(id) else {
                continue;
            };
            let (row_y, row_h) = row_vertical_span(
                window,
                self.rows.get(slot_idx).map(|r| r.row_node),
                slot_rect,
                eff_row_h,
                slot_idx,
            );
            let local_y = row_y - slot_rect.origin.y.value();
            sig = hash_u64(sig, id.0 as u64);
            sig = hash_u64(sig, u64::from(entry.route_loaded));
            sig = hash_u64(sig, (local_y * 4.0).round() as i64 as u64);
            sig = hash_u64(sig, (row_h * 4.0).round() as i64 as u64);
            if entry.route_loaded {
                let (dir_u8, range_q) = match &entry.metrics {
                    Some(m) => {
                        let rq = m
                            .range_ratio
                            .map_or(u16::MAX, |r| (r.clamp(0.0, 1.0) * 1000.0).round() as u16);
                        (m.direction as u8, rq)
                    }
                    None => (PriceDirection::Flat as u8, u16::MAX),
                };
                sig = hash_u64(sig, entry.sparkline.version());
                sig = hash_u64(sig, (dir_u8 as u64) | ((range_q as u64) << 8));
            }
        }

        if !force && self.last_chart_sig == Some(sig) {
            return;
        }
        self.last_chart_sig = Some(sig);

        let mut mesh = ColoredMesh::default();
        let mut polylines: Vec<PolylineLayer> = Vec::with_capacity(slice.len());
        let mut discs: Vec<DiscInstance> = Vec::with_capacity(slice.len() * 2);

        let spark_x0 = spark_col_x + ((spark_col_w - SPARKLINE_W_PX) * 0.5).max(0.0);
        let spark_w = SPARKLINE_W_PX.min(spark_col_w);
        let range_x0 = range_col_x + ((range_col_w - RANGE_TRACK_W_PX) * 0.5).max(0.0);
        let range_w = RANGE_TRACK_W_PX.min(range_col_w);

        for (slot_idx, &id) in slice.iter().enumerate() {
            let Some(entry) = engine.entry(id) else {
                continue;
            };
            if !entry.route_loaded {
                continue;
            }
            let (row_y, row_h) = row_vertical_span(
                window,
                self.rows.get(slot_idx).map(|r| r.row_node),
                slot_rect,
                eff_row_h,
                slot_idx,
            );
            let local_y = row_y - slot_rect.origin.y.value();
            let dir = entry
                .metrics
                .as_ref()
                .map_or(PriceDirection::Flat, |m| m.direction);

            if spark_w > 2.0 && entry.sparkline.len() >= 2 {
                let spark_color = match dir {
                    PriceDirection::Up => p.market_up,
                    PriceDirection::Down => p.market_down,
                    PriceDirection::Flat => p.text_muted,
                };
                let sy = local_y + ((row_h - SPARKLINE_H_PX) * 0.5).max(0.0);
                push_sparkline_into_batch(
                    &entry.sparkline,
                    spark_x0,
                    sy,
                    spark_w,
                    SPARKLINE_H_PX,
                    spark_color,
                    &mut mesh,
                    &mut polylines,
                    &mut discs,
                );
            }

            if range_w > 4.0
                && let Some(ratio) = entry.metrics.as_ref().and_then(|m| m.range_ratio)
            {
                let delta_color = match dir {
                    PriceDirection::Up => p.market_up,
                    PriceDirection::Down => p.market_down,
                    PriceDirection::Flat => p.text_secondary,
                };
                let r = ratio.clamp(0.0, 1.0);
                let track_h = 3.0;
                let track_y = local_y + (row_h - track_h) * 0.5;
                let fill_w = (range_w * r).max(2.0).min(range_w);
                push_mesh_rect(&mut mesh, range_x0, track_y, range_w, track_h, p.divider);
                push_mesh_rect(&mut mesh, range_x0, track_y, fill_w, track_h, delta_color);
                let dot_r = RANGE_DOT_PX * 0.5;
                let dot_cx = range_x0 + dot_r + (range_w - RANGE_DOT_PX).max(0.0) * r;
                let dot_cy = local_y + row_h * 0.5;
                discs.push(DiscInstance::new(
                    LogicalPoint::new(px(dot_cx), px(dot_cy)),
                    dot_r,
                    p.text_primary,
                ));
            }
        }

        let mut content = ChartContent::new();
        if !mesh.indices.is_empty() {
            content.push_mesh(mesh);
        }
        for poly in polylines {
            content.push_polyline(poly);
        }
        if !discs.is_empty() {
            content.push_discs(discs);
        }
        let has_layers = !content.layers.is_empty();
        if has_layers || self.chart_has_content {
            window.set_chart(self.table_chart_canvas, content);
            self.chart_has_content = has_layers;
        }
    }
}

trait IconNameExt {
    #[allow(non_snake_case)]
    fn ArrowRightOrLink() -> IconName;
}

impl IconNameExt for IconName {
    fn ArrowRightOrLink() -> IconName {
        IconName::CaretLineRight
    }
}

fn mount_pane_toolbar(
    ui: &mut UiContext<'_>,
    toolbar_slot: NodeId,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) {
    IconButton::new(IconName::Plus, lang.text("widget.watch_list.add"))
        .tone(ButtonTone::Primary)
        .size(ControlSize::Xs)
        .mount_with(ui, toolbar_slot, move || {
            actions.borrow_mut().push(ViewAction::OpenPicker);
        });
}

fn mount_divider(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    let div = ui.mount_box(
        parent,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(color),
    );
    ui.window.set_pointer_transparent(div, true);
    ui.set_a11y_hidden(div, true);
    div
}

fn row_overlay_layout(width_px: Option<f32>, height_px: f32) -> LayoutStyle {
    let base = LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .height(px(height_px));
    match width_px {
        Some(w) => base.width(px(w)),
        None => base.width_percent(1.0),
    }
}

fn mount_row_overlay_node(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    width_px: Option<f32>,
    height_px: f32,
    visual: VisualStyle,
) -> NodeId {
    let node = ui.mount_box(parent, row_overlay_layout(width_px, height_px), visual);
    ui.window.set_pointer_transparent(node, true);
    ui.set_a11y_hidden(node, true);
    ui.window
        .set_motion_scalar(node, PropertyKind::Opacity, 0.0);
    ui.window
        .set_motion_scalar(node, PropertyKind::TranslateY, 0.0);
    node
}

fn mount_motion_rect_node(ui: &mut UiContext<'_>, parent: NodeId, visual: VisualStyle) -> NodeId {
    let node = ui.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(1.0), px(1.0)),
        visual,
    );
    ui.window.set_pointer_transparent(node, true);
    ui.set_a11y_hidden(node, true);
    ui.window
        .set_motion_scalar(node, PropertyKind::Opacity, 0.0);
    ui.window.set_motion_scalar(node, PropertyKind::RectW, 0.0);
    node
}

fn banner_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(6.0), px(4.0)));
    if shown { base } else { base.display_none() }
}

fn rename_bar_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(26.0))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(6.0), px(2.0)))
        .align_center()
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn tab_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .height(px(22.0))
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .flex_shrink(0.0)
        .align_center()
        .justify_center()
        .relative()
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn mount_tab_slot(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    idx: usize,
    shown: bool,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> TabSlotDom {
    let theme = ui.theme.clone();
    let root = ui.mount_box(
        parent,
        tab_slot_layout(shown),
        VisualStyle::default().with_radius(theme.radius.control),
    );
    ui.set_a11y(root, accesskit::Role::Tab, "", None);
    ui.set_a11y_hidden(root, !shown);
    ui.window.set_pointer_transparent(root, !shown);
    ui.set_focusable(root, FocusPolicy::TabStop);
    ui.set_cursor(root, Cursor::Pointer);

    let label = ui.mount_text_styled(
        root,
        SmolStr::new_static(""),
        micro_text_style(&theme, theme.palette.text_muted, TextAlign::Center),
        LayoutStyle::default().overflow_hidden(),
    );
    ui.window.set_pointer_transparent(label, true);

    let indicator = ui.mount_box(
        root,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(20.0))
            .width_percent(1.0)
            .height(px(2.0)),
        VisualStyle::default()
            .with_background(Color::TRANSPARENT)
            .with_radius(px(1.0)),
    );
    ui.window.set_pointer_transparent(indicator, true);
    ui.set_a11y_hidden(indicator, true);

    let q = Rc::clone(&actions);
    ui.window
        .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                click_count,
                ..
            } => {
                if click_count >= 2 {
                    q.borrow_mut().push(ViewAction::BeginRenameList(idx));
                } else {
                    q.borrow_mut().push(ViewAction::SwitchList(idx));
                }
                Propagation::Stop
            }
            RoutedEvent::PointerDown {
                button: PointerButton::Secondary,
                position,
                ..
            } => {
                q.borrow_mut()
                    .push(ViewAction::OpenTabContextMenu(idx, position));
                Propagation::Stop
            }
            _ => Propagation::Continue,
        });

    TabSlotDom {
        root,
        label,
        indicator,
        shown,
        active: false,
        last_label: SmolStr::new_static(""),
    }
}

fn polarity_colors(theme: &Theme, pol: FilterPolarity, active: bool) -> (Color, Color) {
    if !active {
        return (Color::TRANSPARENT, theme.palette.text_muted);
    }
    match pol {
        FilterPolarity::All => (theme.palette.control_subtle, theme.palette.text_primary),
        FilterPolarity::UpOnly => (theme.palette.market_up_soft, theme.palette.market_up),
        FilterPolarity::DownOnly => (theme.palette.market_down_soft, theme.palette.market_down),
    }
}

fn mount_polarity_pill(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    pol: FilterPolarity,
    text: SmolStr,
    active: bool,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> (FilterPolarity, NodeId, NodeId) {
    let theme = ui.theme.clone();
    let (bg, fg) = polarity_colors(&theme, pol, active);
    let btn = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(20.0))
            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
            .flex_shrink(0.0)
            .align_center()
            .justify_center()
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(bg)
            .with_radius(theme.radius.micro),
    );
    ui.set_a11y(btn, accesskit::Role::Button, text.clone(), None);
    ui.set_focusable(btn, FocusPolicy::TabStop);
    ui.set_cursor(btn, Cursor::Pointer);
    let lbl = ui.mount_text_styled(
        btn,
        text,
        micro_text_style(&theme, fg, TextAlign::Center),
        LayoutStyle::default().overflow_hidden(),
    );
    ui.window.set_pointer_transparent(lbl, true);
    wire_click_handler(ui, btn, false, move || {
        actions.borrow_mut().push(ViewAction::SetPolarity(pol));
    });
    (pol, btn, lbl)
}

fn row_bar_layout(height_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .min_width(px(0.0))
        .height(px(height_px))
        .flex_shrink(0.0)
        .padding(LogicalEdges {
            left: px(ROW_PAD_LEFT_PX),
            right: px(ROW_PAD_RIGHT_PX),
            top: px(0.0),
            bottom: px(0.0),
        })
        .align_center()
        .gap(px(COL_GAP_PX), px(0.0))
        .overflow_hidden()
}

fn col_track_base(col: WatchColumn) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .height_percent(1.0)
        .align_center()
        .overflow_hidden();
    match col {
        WatchColumn::Instrument => base
            .flex_grow(2.5)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .gap(px(INSTRUMENT_COL_GAP_PX), px(0.0)),
        WatchColumn::Sparkline => base
            .width(px(SPARKLINE_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        WatchColumn::Price => base
            .flex_grow(1.15)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .justify_end(),
        WatchColumn::Change => base
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .justify_end(),
        WatchColumn::ChangePercent => base.width(px(PCT_COL_W_PX)).flex_shrink(0.0).justify_end(),
        WatchColumn::RangeBar => base
            .width(px(RANGE_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        WatchColumn::Volume => base
            .flex_grow(1.15)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .justify_end(),
        WatchColumn::Notional => base
            .flex_grow(1.2)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .justify_end(),
    }
}

fn header_text_align(col: WatchColumn) -> TextAlign {
    if col.is_right_aligned() {
        TextAlign::End
    } else if matches!(col, WatchColumn::Sparkline | WatchColumn::RangeBar) {
        TextAlign::Center
    } else {
        TextAlign::Start
    }
}

fn header_hover_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
        .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn header_col_layout(col: WatchColumn, tier: WidthTier) -> LayoutStyle {
    let mut base = col_track_base(col).gap(px(2.0), px(0.0));
    if col.sort_column().is_some() {
        base = base.height(px(HEADER_PILL_HEIGHT_PX));
    }
    if tier.shows_column(col) {
        base
    } else {
        base.display_none()
    }
}

fn row_col_layout(col: WatchColumn, tier: WidthTier) -> LayoutStyle {
    let base = col_track_base(col);
    if tier.shows_column(col) {
        base
    } else {
        base.display_none()
    }
}

fn mount_header_col(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    col: WatchColumn,
    tier: WidthTier,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> HeaderColDom {
    let theme = ui.theme.clone();
    let sort_col = col.sort_column();
    let root_visual = if sort_col.is_some() {
        VisualStyle::default().with_radius(theme.radius.micro)
    } else {
        VisualStyle::default()
    };
    let root = ui.mount_box(parent, header_col_layout(col, tier), root_visual);
    ui.set_a11y(root, accesskit::Role::ColumnHeader, "", None);
    ui.set_a11y_hidden(root, !tier.shows_column(col));

    if let Some(sc) = sort_col {
        ui.set_focusable(root, FocusPolicy::TabStop);
        ui.set_cursor(root, Cursor::Pointer);
        ui.window
            .set_state_style(root, header_hover_state_style(&theme));
        let q_click = Rc::clone(&actions);
        wire_click_handler(ui, root, false, move || {
            q_click.borrow_mut().push(ViewAction::ToggleSort(sc));
        });
        let q_hover = actions;
        ui.window
            .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
                RoutedEvent::PointerEnter { .. } => {
                    q_hover
                        .borrow_mut()
                        .push(ViewAction::HeaderHover(col, true));
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave => {
                    q_hover
                        .borrow_mut()
                        .push(ViewAction::HeaderHover(col, false));
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });
    }

    let align = header_text_align(col);

    let (label, sort_icon) = if col.is_right_aligned() {
        let icon = Icon::new(IconName::SortDesc)
            .size(px(10.0))
            .color(theme.palette.accent)
            .mount(ui, root);
        ui.window.set_pointer_transparent(icon, true);
        ui.set_a11y_hidden(icon, true);
        let _ = ui
            .window
            .set_visual_style(icon, VisualStyle::default().with_opacity(0.0));

        let lbl = ui.mount_text_styled(
            root,
            SmolStr::new_static(""),
            micro_text_style(&theme, theme.palette.text_muted, align),
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(lbl, true);
        (lbl, icon)
    } else {
        let mut lbl_layout = LayoutStyle::default()
            .min_width(px(0.0))
            .flex_shrink(1.0)
            .overflow_hidden();
        if col == WatchColumn::Instrument {
            lbl_layout = lbl_layout.margin(LogicalEdges {
                left: px(INSTRUMENT_PIN_GUTTER_PX),
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
            });
        }
        let lbl = ui.mount_text_styled(
            root,
            SmolStr::new_static(""),
            micro_text_style(&theme, theme.palette.text_muted, align),
            lbl_layout,
        );
        ui.window.set_pointer_transparent(lbl, true);

        let icon = Icon::new(IconName::SortAsc)
            .size(px(10.0))
            .color(theme.palette.accent)
            .mount(ui, root);
        ui.window.set_pointer_transparent(icon, true);
        ui.set_a11y_hidden(icon, true);
        let _ = ui
            .window
            .set_visual_style(icon, VisualStyle::default().with_opacity(0.0));
        (lbl, icon)
    };

    HeaderColDom {
        col,
        root,
        label,
        sort_icon,
        last_text: SmolStr::new_static(""),
        last_sort: None,
        hovered: false,
        last_hovered: false,
    }
}

fn wire_table_slot_events(
    ui: &mut UiContext<'_>,
    body_root: NodeId,
    table_slot: NodeId,
    search_text_node: NodeId,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    pressed_slot: Rc<RefCell<Option<usize>>>,
    dragging_active: Rc<RefCell<bool>>,
) {
    let q_global_key = Rc::clone(&actions);
    ui.window
        .on_event(body_root, EventPhase::Bubble, move |ev, win| {
            if win.focused_node() == Some(search_text_node) {
                return Propagation::Continue;
            }
            if let RoutedEvent::KeyDown { key, modifiers, .. } = ev.event {
                if (modifiers.contains(Modifiers::CTRL) && key == KeyCode::KeyF)
                    || (modifiers.is_empty() && key == KeyCode::Slash)
                {
                    q_global_key.borrow_mut().push(ViewAction::FocusSearch);
                    return Propagation::Stop;
                }
                if key == KeyCode::Escape {
                    q_global_key.borrow_mut().push(ViewAction::EscapePressed);
                    return Propagation::Stop;
                }
            }
            Propagation::Continue
        });

    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let q = Rc::clone(&actions);
        let pressed = Rc::clone(&pressed_slot);
        let dragging = Rc::clone(&dragging_active);
        ui.window
            .on_event(table_slot, phase, move |ev, win| match ev.event {
                RoutedEvent::PointerMove { position, .. } => {
                    q.borrow_mut().push(ViewAction::TablePointerMove(position));
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave if phase == EventPhase::Target => {
                    *pressed.borrow_mut() = None;
                    q.borrow_mut().push(ViewAction::TablePointerLeave);
                    Propagation::Continue
                }
                RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Primary,
                    ..
                } if phase == EventPhase::Target => {
                    win.focus_node(table_slot, false);
                    let rect = win.node_screen_rect(table_slot);
                    let rel_y = position.y.value() - rect.origin.y.value();
                    if rel_y >= 0.0 && rect.size.height.value() > 1.0 {
                        let dpr = win.scale().value().max(1.0);
                        let row_h = scale_logical_length(28.0, dpr) / dpr;
                        let approx = (rel_y / row_h.max(1.0)).floor() as usize;
                        *pressed.borrow_mut() = Some(approx);
                    }
                    Propagation::Stop
                }
                RoutedEvent::PointerUp {
                    position,
                    button: PointerButton::Primary,
                    ..
                } => {
                    if *dragging.borrow() {
                        win.release_pointer(table_slot);
                        *dragging.borrow_mut() = false;
                        *pressed.borrow_mut() = None;
                        q.borrow_mut().push(ViewAction::FinishDrag(position));
                        return Propagation::Stop;
                    }
                    if phase == EventPhase::Target && pressed.borrow_mut().take().is_some() {
                        let rect = win.node_screen_rect(table_slot);
                        let rel_y = position.y.value() - rect.origin.y.value();
                        if rel_y >= 0.0 && rel_y < rect.size.height.value() {
                            q.borrow_mut().push(ViewAction::TablePointerMove(position));
                            q.borrow_mut().push(ViewAction::ClickSlot(usize::MAX));
                        }
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Secondary,
                    ..
                } if phase == EventPhase::Target => {
                    win.focus_node(table_slot, false);
                    q.borrow_mut().push(ViewAction::TablePointerMove(position));
                    q.borrow_mut()
                        .push(ViewAction::OpenRowContextMenu(usize::MAX, position));
                    Propagation::Stop
                }
                RoutedEvent::Scroll { delta_y, .. } => {
                    if delta_y.is_finite() && delta_y.abs() > 0.01 {
                        q.borrow_mut().push(ViewAction::Scroll(delta_y));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::KeyDown { key, modifiers, .. } if phase == EventPhase::Target => {
                    match key {
                        KeyCode::ArrowDown => {
                            q.borrow_mut().push(ViewAction::StepHighlight(1));
                            Propagation::Stop
                        }
                        KeyCode::ArrowUp => {
                            q.borrow_mut().push(ViewAction::StepHighlight(-1));
                            Propagation::Stop
                        }
                        KeyCode::Delete | KeyCode::Backspace => {
                            q.borrow_mut().push(ViewAction::RemoveHighlighted);
                            Propagation::Stop
                        }
                        KeyCode::KeyF if modifiers.contains(Modifiers::CTRL) => {
                            q.borrow_mut().push(ViewAction::FocusSearch);
                            Propagation::Stop
                        }
                        KeyCode::Slash if modifiers.is_empty() => {
                            q.borrow_mut().push(ViewAction::FocusSearch);
                            Propagation::Stop
                        }
                        KeyCode::Escape => {
                            q.borrow_mut().push(ViewAction::EscapePressed);
                            Propagation::Stop
                        }
                        _ => Propagation::Continue,
                    }
                }
                _ => Propagation::Continue,
            });
    }
}

fn hover_action_pill_visual(theme: &Theme) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(blend_over(p.glass_overlay, p.canvas))
        .with_border(px(1.0), p.content_border)
        .with_radius(theme.radius.micro)
}

fn retry_all_visual(theme: &Theme, visible: bool) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(p.danger.with_opacity(0.16))
        .with_border(px(1.0), p.danger.with_opacity(0.45))
        .with_radius(theme.radius.micro)
        .with_opacity(if visible { 1.0 } else { 0.0 })
}

fn hover_drag_handle_layout(row_h: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .size(px(DRAG_HANDLE_W_PX), px(row_h))
        .align_center()
        .justify_center()
        .overflow_hidden()
}

fn hover_action_cluster_layout(row_h: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_right_top(px(4.0), px(0.0))
        .size(px(HOVER_CLUSTER_W_PX), px(row_h))
        .align_center()
        .justify_end()
        .gap(px(3.0), px(0.0))
        .overflow_hidden()
}

fn mount_hover_drag_handle(
    ui: &mut UiContext<'_>,
    table_slot: NodeId,
    row_h: f32,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dragging_active: Rc<RefCell<bool>>,
) -> HoverDragDom {
    let handle = ui.mount_box(
        table_slot,
        hover_drag_handle_layout(row_h),
        VisualStyle::default().with_opacity(0.0),
    );
    ui.set_z_index(handle, OVERLAY_Z_INDEX);
    ui.set_cursor(handle, Cursor::Grab);
    ui.set_a11y(
        handle,
        accesskit::Role::Button,
        lang.text("widget.watch_list.drag_reorder"),
        None,
    );
    ui.window.set_pointer_transparent(handle, true);
    ui.set_a11y_hidden(handle, true);

    let icon = Icon::new(IconName::DotsSixVertical)
        .size(px(11.0))
        .color(ui.theme.palette.text_muted)
        .mount(ui, handle);
    ui.window.set_pointer_transparent(icon, true);

    ui.window
        .on_event(handle, EventPhase::Target, move |ev, win| {
            if let RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            } = ev.event
            {
                *dragging_active.borrow_mut() = true;
                win.capture_pointer_with_cursor(table_slot, Cursor::Grabbing);
                actions.borrow_mut().push(ViewAction::BeginDrag(usize::MAX));
                return Propagation::Stop;
            }
            Propagation::Continue
        });

    HoverDragDom {
        handle,
        icon,
        visible: false,
        last_y: -1.0,
    }
}

fn mount_hover_action_cluster(
    ui: &mut UiContext<'_>,
    table_slot: NodeId,
    row_h: f32,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> HoverActionDom {
    let theme = ui.theme.clone();
    let cluster = ui.mount_box(
        table_slot,
        hover_action_cluster_layout(row_h),
        VisualStyle::default().with_opacity(0.0),
    );
    ui.set_z_index(cluster, OVERLAY_Z_INDEX);
    ui.window.set_pointer_transparent(cluster, true);

    let (retry_btn, retry_icon) = mount_hover_icon_btn(
        ui,
        cluster,
        IconName::Refresh,
        theme.palette.warning,
        lang.text("common.retry"),
        ViewAction::HoverRetry,
        Rc::clone(&actions),
    );
    let (pin_btn, pin_icon) = mount_hover_icon_btn(
        ui,
        cluster,
        IconName::Pin,
        theme.palette.text_secondary,
        lang.text("widget.watch_list.pin"),
        ViewAction::HoverPin,
        Rc::clone(&actions),
    );
    let (remove_btn, remove_icon) = mount_hover_icon_btn(
        ui,
        cluster,
        IconName::Close,
        theme.palette.text_secondary,
        lang.text("widget.watch_list.remove"),
        ViewAction::HoverRemove,
        actions,
    );

    HoverActionDom {
        cluster,
        retry_btn,
        retry_icon,
        pin_btn,
        pin_icon,
        remove_btn,
        remove_icon,
        visible: false,
        retry_visible: false,
        last_pinned: false,
        last_y: -1.0,
        last_symbol: SmolStr::new_static(""),
    }
}

fn mount_hover_icon_btn(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    icon_name: IconName,
    color: Color,
    a11y_label: SmolStr,
    action: ViewAction,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> (NodeId, NodeId) {
    let theme = ui.theme.clone();
    let btn = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .size(px(HOVER_ACTION_BTN_PX), px(HOVER_ACTION_BTN_PX))
            .flex_shrink(0.0)
            .align_center()
            .justify_center()
            .overflow_hidden(),
        hover_action_pill_visual(&theme),
    );
    ui.set_a11y(btn, accesskit::Role::Button, a11y_label, None);
    ui.set_cursor(btn, Cursor::Pointer);
    ui.window.set_pointer_transparent(btn, true);
    ui.set_a11y_hidden(btn, true);

    let icon = Icon::new(icon_name)
        .size(px(11.0))
        .color(color)
        .mount(ui, btn);
    ui.window.set_pointer_transparent(icon, true);

    ui.window.on_event(btn, EventPhase::Target, move |ev, _| {
        if let RoutedEvent::PointerDown {
            button: PointerButton::Primary,
            ..
        } = ev.event
        {
            return Propagation::Stop;
        }
        Propagation::Continue
    });
    wire_click_handler(ui, btn, false, move || {
        actions.borrow_mut().push(action.clone());
    });

    (btn, icon)
}

fn mount_row_slot(
    ui: &mut UiContext<'_>,
    backdrop_layer: NodeId,
    rows_layer: NodeId,
    slot_idx: usize,
    row_h: f32,
    eff_row_h: f32,
    tier: WidthTier,
) -> RowSlotDom {
    let theme = ui.theme.clone();
    let p = theme.palette;

    let flash_bar = mount_row_overlay_node(
        ui,
        backdrop_layer,
        None,
        eff_row_h,
        VisualStyle::default().with_background(p.market_up),
    );

    let row_node = ui.mount_box(
        rows_layer,
        row_bar_layout(row_h).relative(),
        VisualStyle::default().with_opacity(0.0),
    );
    ui.window.set_pointer_transparent(row_node, true);
    ui.set_a11y(
        row_node,
        accesskit::Role::Row,
        format_smolstr!("row {slot_idx}"),
        None,
    );
    ui.set_a11y_hidden(row_node, true);

    let c0 = mount_row_cell(ui, row_node, WatchColumn::Instrument, tier);
    let c1 = mount_row_cell(ui, row_node, WatchColumn::Sparkline, tier);
    let c2 = mount_row_cell(ui, row_node, WatchColumn::Price, tier);
    let c3 = mount_row_cell(ui, row_node, WatchColumn::Change, tier);
    let c4 = mount_row_cell(ui, row_node, WatchColumn::ChangePercent, tier);
    let c5 = mount_row_cell(ui, row_node, WatchColumn::RangeBar, tier);
    let c6 = mount_row_cell(ui, row_node, WatchColumn::Volume, tier);
    let c7 = mount_row_cell(ui, row_node, WatchColumn::Notional, tier);

    let pin_icon = Icon::new(IconName::Pin)
        .size(px(PIN_ICON_SIZE_PX))
        .color(p.accent)
        .mount(ui, c0);
    ui.window.set_pointer_transparent(pin_icon, true);
    ui.set_a11y_hidden(pin_icon, true);
    let _ = ui
        .window
        .set_visual_style(pin_icon, VisualStyle::default().with_opacity(0.0));

    let venue_icon = Icon::new(IconName::BrandBinance)
        .size(px(12.0))
        .color(p.text_secondary)
        .mount(ui, c0);
    ui.window.set_pointer_transparent(venue_icon, true);
    ui.set_a11y_hidden(venue_icon, true);

    let symbol_node = ui.mount_text_styled(
        c0,
        SmolStr::new_static(""),
        label_text_style(&theme, p.text_primary),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(symbol_node, true);

    let health_dot = ui.mount_box(
        c0,
        LayoutStyle::default()
            .size(px(5.0), px(5.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.warning)
            .with_radius(px(2.5))
            .with_opacity(0.0),
    );
    ui.window.set_pointer_transparent(health_dot, true);
    ui.set_a11y_hidden(health_dot, true);

    let price_node = ui.mount_text_styled(
        c2,
        SmolStr::new_static(""),
        numeric_cell_style(&theme, p.text_primary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(price_node, true);

    let change_node = ui.mount_text_styled(
        c3,
        SmolStr::new_static(""),
        numeric_cell_style(&theme, p.text_secondary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(change_node, true);

    let pct_pill = ui.mount_box(
        c4,
        LayoutStyle::default()
            .row()
            .width(px(PCT_PILL_W_PX))
            .height(px(PCT_PILL_H_PX))
            .flex_shrink(0.0)
            .align_center()
            .justify_center()
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(p.control_subtle)
            .with_radius(theme.radius.micro),
    );
    ui.window.set_pointer_transparent(pct_pill, true);
    let pct_text = ui.mount_text_styled(
        pct_pill,
        SmolStr::new_static(""),
        pct_pill_text_style(&theme, p.text_secondary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(pct_text, true);

    let range_na = ui.mount_text_styled(
        c5,
        SmolStr::new_static(""),
        micro_text_style(&theme, p.text_muted, TextAlign::Center),
        LayoutStyle::default().width_percent(1.0).overflow_hidden(),
    );
    ui.window.set_pointer_transparent(range_na, true);
    ui.set_a11y_hidden(range_na, true);

    let volume_node = ui.mount_text_styled(
        c6,
        SmolStr::new_static(""),
        numeric_cell_style(&theme, p.text_primary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(volume_node, true);

    let notional_node = ui.mount_text_styled(
        c7,
        SmolStr::new_static(""),
        numeric_cell_style(&theme, p.text_primary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(notional_node, true);

    let unloaded_notice = ui.mount_text_styled(
        row_node,
        SmolStr::new_static(""),
        meta_text_style(&theme, p.text_muted, TextAlign::End),
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .width_percent(1.0)
            .height_percent(1.0)
            .padding(LogicalEdges {
                left: px(160.0),
                right: px(ROW_PAD_RIGHT_PX),
                top: px(6.0),
                bottom: px(0.0),
            })
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(unloaded_notice, true);
    ui.set_a11y_hidden(unloaded_notice, true);

    RowSlotDom {
        flash_bar,
        row_node,
        cells: [c0, c1, c2, c3, c4, c5, c6, c7],
        pin_icon,
        venue_icon,
        symbol_node,
        health_dot,
        price_node,
        change_node,
        pct_pill,
        pct_text,
        range_na,
        volume_node,
        notional_node,
        unloaded_notice,
        active: false,
        bound_id: None,
        last_selected: false,
        last_pinned: false,
        last_loaded: true,
        last_icon: None,
        last_symbol: SmolStr::new_static(""),
        last_health_kind: u8::MAX,
        last_price: SmolStr::new_static(""),
        last_price_dim: None,
        last_price_dir: None,
        last_change: SmolStr::new_static(""),
        last_change_dim: None,
        last_pct: SmolStr::new_static(""),
        last_range_na: false,
        last_volume: SmolStr::new_static(""),
        last_notional: SmolStr::new_static(""),
        last_unloaded_text: SmolStr::new_static(""),
        last_flash_up: None,
        flash_active: false,
        last_local_y: -1.0,
    }
}

fn mount_row_cell(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    col: WatchColumn,
    tier: WidthTier,
) -> NodeId {
    let cell = ui.mount_box(parent, row_col_layout(col, tier), VisualStyle::default());
    ui.window.set_pointer_transparent(cell, true);
    cell
}

#[allow(clippy::too_many_arguments)]
fn sync_row_slot(
    window: &mut Window,
    theme: &Theme,
    slot: &mut RowSlotDom,
    slot_idx: usize,
    entry: &UniverseEntry,
    is_selected: bool,
    is_pinned: bool,
    tier: WidthTier,
    slot_rect: LogicalRect,
    eff_row_h: f32,
    has_rect: bool,
    flash_action: SlotFlashAction,
    force: bool,
) {
    let p = theme.palette;
    let rebind = !slot.active || slot.bound_id != Some(entry.id);
    if !slot.active || force {
        slot.active = true;
        let _ = window.set_visual_style(slot.row_node, VisualStyle::default().with_opacity(1.0));
        window.set_a11y_hidden(slot.row_node, false);
    }
    slot.bound_id = Some(entry.id);

    if rebind || slot.last_selected != is_selected {
        slot.last_selected = is_selected;
        window.set_a11y_selected(slot.row_node, Some(is_selected));
    }

    if rebind || force || slot.last_pinned != is_pinned {
        slot.last_pinned = is_pinned;
        let _ = window.set_visual_style(
            slot.pin_icon,
            VisualStyle::default().with_opacity(if is_pinned { 1.0 } else { 0.0 }),
        );
    }

    if rebind || force || slot.last_icon != Some(entry.venue_icon) {
        slot.last_icon = Some(entry.venue_icon);
        Icon::new(entry.venue_icon)
            .size(px(12.0))
            .color(p.text_secondary)
            .update_node(window, slot.venue_icon, p.text_secondary);
    }

    if rebind
        || force
        || slot.last_symbol != entry.instrument_label
        || slot.last_loaded != entry.route_loaded
    {
        slot.last_symbol = entry.instrument_label.clone();
        let sym_color = if entry.route_loaded {
            p.text_primary
        } else {
            p.text_muted
        };
        window.set_text_content_paint_only(
            slot.symbol_node,
            TextContent::styled(
                entry.instrument_label.clone(),
                label_text_style(theme, sym_color),
            ),
        );
        window.set_a11y(
            slot.row_node,
            accesskit::Role::Row,
            format_smolstr!("row {slot_idx} {}", entry.instrument_label),
            None,
        );
    }

    let health_kind = match entry.health {
        StreamHealth::Live => 0,
        StreamHealth::Loading | StreamHealth::Reconnecting(_) | StreamHealth::Resyncing => 1,
        StreamHealth::Failed(_) => 2,
        StreamHealth::Unloaded => 3,
    };
    if rebind || force || slot.last_health_kind != health_kind {
        slot.last_health_kind = health_kind;
        match health_kind {
            0 => {
                let _ = window
                    .set_visual_style(slot.health_dot, VisualStyle::default().with_opacity(0.0));
            }
            1 => {
                let _ = window.set_visual_style(
                    slot.health_dot,
                    VisualStyle::default()
                        .with_background(p.warning)
                        .with_radius(px(2.5))
                        .with_opacity(1.0),
                );
            }
            2 => {
                let _ = window.set_visual_style(
                    slot.health_dot,
                    VisualStyle::default()
                        .with_background(p.danger)
                        .with_radius(px(2.5))
                        .with_opacity(1.0),
                );
            }
            _ => {
                let _ = window.set_visual_style(
                    slot.health_dot,
                    VisualStyle::default()
                        .with_background(p.text_muted)
                        .with_radius(px(2.5))
                        .with_opacity(0.8),
                );
            }
        }
    }

    slot.last_loaded = entry.route_loaded;

    if !entry.route_loaded {
        if rebind || force || slot.last_unloaded_text != entry.unloaded_notice {
            slot.last_unloaded_text = entry.unloaded_notice.clone();
            window.set_text_content_paint_only(
                slot.unloaded_notice,
                TextContent::styled(
                    entry.unloaded_notice.clone(),
                    meta_text_style(theme, p.text_muted, TextAlign::End),
                ),
            );
            window.set_a11y_hidden(slot.unloaded_notice, false);
        }
        clear_numeric_cells(window, slot);
        apply_slot_flash(window, theme, slot, SlotFlashAction::EnsureOff, force);
        return;
    }

    if !slot.last_unloaded_text.is_empty() {
        slot.last_unloaded_text = SmolStr::new_static("");
        window.set_text_paint_only(slot.unloaded_notice, "");
        window.set_a11y_hidden(slot.unloaded_notice, true);
    }

    let (dir, price_span, change_span, pct_text, range_ratio, vol_text, not_text) =
        match &entry.metrics {
            Some(m) => (
                m.direction,
                &m.price,
                &m.change,
                m.change_percent.as_str(),
                m.range_ratio,
                &m.volume,
                &m.notional,
            ),
            None => {
                let empty = FormattedSpanText::empty_placeholder();
                sync_placeholder_cells(window, theme, slot, &empty, tier, force);
                sync_flash_geometry_and_action(
                    window,
                    theme,
                    slot,
                    slot_idx,
                    slot_rect,
                    eff_row_h,
                    has_rect,
                    flash_action,
                    force,
                );
                return;
            }
        };

    let dir_changed = rebind || force || slot.last_price_dir != Some(dir);
    slot.last_price_dir = Some(dir);

    let price_color = match dir {
        PriceDirection::Up => p.market_up,
        PriceDirection::Down => p.market_down,
        PriceDirection::Flat => p.text_primary,
    };
    let delta_color = match dir {
        PriceDirection::Up => p.market_up,
        PriceDirection::Down => p.market_down,
        PriceDirection::Flat => p.text_secondary,
    };

    if dir_changed
        || slot.last_price != price_span.text
        || slot.last_price_dim != price_span.dim_start
    {
        slot.last_price = price_span.text.clone();
        slot.last_price_dim = price_span.dim_start;
        window.set_text_content_paint_only(
            slot.price_node,
            build_dimmed_text(
                price_span,
                numeric_cell_style(theme, price_color),
                p.text_dim,
            ),
        );
    }

    if tier.shows_column(WatchColumn::Change)
        && (dir_changed
            || slot.last_change != change_span.text
            || slot.last_change_dim != change_span.dim_start)
    {
        slot.last_change = change_span.text.clone();
        slot.last_change_dim = change_span.dim_start;
        window.set_text_content_paint_only(
            slot.change_node,
            build_dimmed_text(
                change_span,
                numeric_cell_style(theme, delta_color),
                p.text_dim,
            ),
        );
    }

    if dir_changed || slot.last_pct.as_str() != pct_text {
        slot.last_pct = SmolStr::new(pct_text);
        let (pill_bg, pill_fg) = match dir {
            PriceDirection::Up => (p.market_up_soft, p.market_up),
            PriceDirection::Down => (p.market_down_soft, p.market_down),
            PriceDirection::Flat => (p.control_subtle, p.text_secondary),
        };
        let _ = window.set_visual_style(
            slot.pct_pill,
            VisualStyle::default()
                .with_background(pill_bg)
                .with_radius(theme.radius.micro),
        );
        window.set_text_content_paint_only(
            slot.pct_text,
            TextContent::styled(slot.last_pct.clone(), pct_pill_text_style(theme, pill_fg)),
        );
    }

    if tier.shows_column(WatchColumn::Volume) && (rebind || force || &slot.last_volume != vol_text)
    {
        slot.last_volume = vol_text.clone();
        let col = if vol_text == "--" {
            p.text_muted
        } else {
            p.text_primary
        };
        window.set_text_content_paint_only(
            slot.volume_node,
            TextContent::styled(vol_text.clone(), numeric_cell_style(theme, col)),
        );
    }

    if tier.shows_column(WatchColumn::Notional)
        && (rebind || force || &slot.last_notional != not_text)
    {
        slot.last_notional = not_text.clone();
        let col = if not_text == "--" {
            p.text_muted
        } else {
            p.text_primary
        };
        window.set_text_content_paint_only(
            slot.notional_node,
            TextContent::styled(not_text.clone(), numeric_cell_style(theme, col)),
        );
    }

    if tier.shows_column(WatchColumn::RangeBar) {
        let show_na = range_ratio.is_none();
        if rebind || force || slot.last_range_na != show_na {
            slot.last_range_na = show_na;
            if show_na {
                window.set_text_content_paint_only(
                    slot.range_na,
                    TextContent::styled(
                        SmolStr::new_static("--"),
                        micro_text_style(theme, p.text_muted, TextAlign::Center),
                    ),
                );
            } else {
                window.set_text_paint_only(slot.range_na, "");
            }
        }
    }

    sync_flash_geometry_and_action(
        window,
        theme,
        slot,
        slot_idx,
        slot_rect,
        eff_row_h,
        has_rect,
        flash_action,
        force,
    );
}

#[allow(clippy::too_many_arguments)]
fn push_sparkline_into_batch(
    ring: &SparklineRing,
    origin_x: f32,
    origin_y: f32,
    width: f32,
    height: f32,
    color: Color,
    mesh: &mut ColoredMesh,
    polylines: &mut Vec<PolylineLayer>,
    discs: &mut Vec<DiscInstance>,
) {
    let n = ring.len();
    if n < 2 {
        return;
    }
    let lo = ring.min();
    let hi = ring.max();
    let span = hi - lo;
    let pad_y = 2.0;
    let inner_h = (height - pad_y * 2.0).max(2.0);
    let step_x = width / ((n - 1) as f32);
    let mut pts = Vec::with_capacity(n);
    for i in 0..n {
        let v = ring.get(i);
        let norm = if span > 1e-6 {
            ((v - lo) / span).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let x = origin_x + (i as f32) * step_x;
        let y = origin_y + pad_y + (1.0 - norm) * inner_h;
        pts.push(LogicalPoint::new(px(x), px(y)));
    }
    let last_pt = *pts.last().expect("at least 2 points");
    push_area_strip(
        mesh,
        &pts,
        origin_y + height - 1.0,
        color.with_opacity(0.22),
        color.with_opacity(0.0),
    );
    polylines.push(PolylineLayer::new(pts, px(1.25), color));
    discs.push(DiscInstance::new(last_pt, 1.8, color));
}

fn push_area_strip(
    mesh: &mut ColoredMesh,
    top: &[LogicalPoint],
    base_y: f32,
    top_col: Color,
    bot_col: Color,
) {
    if top.len() < 2 {
        return;
    }
    let base = mesh.vertices.len() as u32;
    for p in top {
        mesh.vertices
            .push(ColoredVertex::new(p.x.0, p.y.0, top_col));
        mesh.vertices
            .push(ColoredVertex::new(p.x.0, base_y, bot_col));
    }
    for i in 0..top.len() - 1 {
        let b = base + (i * 2) as u32;
        mesh.indices
            .extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
    }
}

fn push_mesh_rect(mesh: &mut ColoredMesh, x: f32, y: f32, w: f32, h: f32, color: Color) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let base = mesh.vertices.len() as u32;
    mesh.vertices.push(ColoredVertex::new(x, y, color));
    mesh.vertices.push(ColoredVertex::new(x + w, y, color));
    mesh.vertices.push(ColoredVertex::new(x + w, y + h, color));
    mesh.vertices.push(ColoredVertex::new(x, y + h, color));
    mesh.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[inline(always)]
fn hash_u64(h: u64, v: u64) -> u64 {
    (h ^ v).wrapping_mul(0x0000_0100_0000_01b3)
}

#[inline(always)]
fn hash_color(h: u64, c: Color) -> u64 {
    let [r, g, b, a] = c.to_srgb_u8();
    hash_u64(
        h,
        (r as u64) | ((g as u64) << 8) | ((b as u64) << 16) | ((a as u64) << 24),
    )
}

fn sync_placeholder_cells(
    window: &mut Window,
    theme: &Theme,
    slot: &mut RowSlotDom,
    empty: &FormattedSpanText,
    tier: WidthTier,
    force: bool,
) {
    let muted = theme.palette.text_muted;
    if force || slot.last_price != empty.text {
        slot.last_price = empty.text.clone();
        slot.last_price_dim = None;
        slot.last_price_dir = Some(PriceDirection::Flat);
        window.set_text_content_paint_only(
            slot.price_node,
            TextContent::styled(empty.text.clone(), numeric_cell_style(theme, muted)),
        );
    }
    if force || slot.last_change != empty.text {
        slot.last_change = empty.text.clone();
        slot.last_change_dim = None;
        window.set_text_content_paint_only(
            slot.change_node,
            TextContent::styled(empty.text.clone(), numeric_cell_style(theme, muted)),
        );
    }
    if force || slot.last_pct != empty.text {
        slot.last_pct = empty.text.clone();
        let _ = window.set_visual_style(
            slot.pct_pill,
            VisualStyle::default()
                .with_background(theme.palette.control_subtle)
                .with_radius(theme.radius.micro),
        );
        window.set_text_content_paint_only(
            slot.pct_text,
            TextContent::styled(empty.text.clone(), pct_pill_text_style(theme, muted)),
        );
    }
    if force || slot.last_volume != empty.text {
        slot.last_volume = empty.text.clone();
        window.set_text_content_paint_only(
            slot.volume_node,
            TextContent::styled(empty.text.clone(), numeric_cell_style(theme, muted)),
        );
    }
    if force || slot.last_notional != empty.text {
        slot.last_notional = empty.text.clone();
        window.set_text_content_paint_only(
            slot.notional_node,
            TextContent::styled(empty.text.clone(), numeric_cell_style(theme, muted)),
        );
    }
    if tier.shows_column(WatchColumn::RangeBar) && (force || !slot.last_range_na) {
        slot.last_range_na = true;
        window.set_text_content_paint_only(
            slot.range_na,
            TextContent::styled(
                SmolStr::new_static("--"),
                micro_text_style(theme, muted, TextAlign::Center),
            ),
        );
    }
}

fn clear_numeric_cells(window: &mut Window, slot: &mut RowSlotDom) {
    slot.last_price = SmolStr::new_static("");
    slot.last_change = SmolStr::new_static("");
    slot.last_pct = SmolStr::new_static("");
    slot.last_volume = SmolStr::new_static("");
    slot.last_notional = SmolStr::new_static("");
    slot.last_range_na = false;
    window.set_text_paint_only(slot.price_node, "");
    window.set_text_paint_only(slot.change_node, "");
    window.set_text_paint_only(slot.pct_text, "");
    let _ = window.set_visual_style(slot.pct_pill, VisualStyle::default());
    window.set_text_paint_only(slot.volume_node, "");
    window.set_text_paint_only(slot.notional_node, "");
    window.set_text_paint_only(slot.range_na, "");
}

#[allow(clippy::too_many_arguments)]
fn sync_flash_geometry_and_action(
    window: &mut Window,
    theme: &Theme,
    slot: &mut RowSlotDom,
    slot_idx: usize,
    slot_rect: LogicalRect,
    eff_row_h: f32,
    has_rect: bool,
    action: SlotFlashAction,
    force: bool,
) {
    if has_rect {
        let (row_y, _row_h) =
            row_vertical_span(window, Some(slot.row_node), slot_rect, eff_row_h, slot_idx);
        let local_y = row_y - slot_rect.origin.y.value();
        if force || (slot.last_local_y - local_y).abs() > 0.25 {
            slot.last_local_y = local_y;
            window.set_motion_scalar(slot.flash_bar, PropertyKind::TranslateY, local_y);
        }
        apply_slot_flash(window, theme, slot, action, force);
    } else {
        apply_slot_flash(window, theme, slot, SlotFlashAction::EnsureOff, force);
    }
}

fn apply_slot_flash(
    window: &mut Window,
    theme: &Theme,
    slot: &mut RowSlotDom,
    action: SlotFlashAction,
    force: bool,
) {
    match action {
        SlotFlashAction::TriggerFresh {
            is_up,
            peak_opacity,
            duration_s,
        } => {
            if force || slot.last_flash_up != Some(is_up) {
                let col = theme.market_color(is_up);
                let _ = window
                    .set_visual_style(slot.flash_bar, VisualStyle::default().with_background(col));
                slot.last_flash_up = Some(is_up);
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
            is_up,
            from_opacity,
            remaining_s,
        } => {
            if force || slot.last_flash_up != Some(is_up) {
                let col = theme.market_color(is_up);
                let _ = window
                    .set_visual_style(slot.flash_bar, VisualStyle::default().with_background(col));
                slot.last_flash_up = Some(is_up);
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

fn deactivate_row_slot(window: &mut Window, slot: &mut RowSlotDom) {
    if !slot.active {
        return;
    }
    slot.active = false;
    slot.bound_id = None;
    slot.last_selected = false;
    slot.last_pinned = false;
    slot.last_symbol = SmolStr::new_static("");
    slot.last_unloaded_text = SmolStr::new_static("");
    slot.flash_active = false;
    let _ = window.set_visual_style(slot.row_node, VisualStyle::default().with_opacity(0.0));
    window.set_a11y_hidden(slot.row_node, true);
    window.set_a11y_hidden(slot.unloaded_notice, true);
    window.set_text_paint_only(slot.symbol_node, "");
    window.set_text_paint_only(slot.unloaded_notice, "");
    let _ = window.set_visual_style(slot.pin_icon, VisualStyle::default().with_opacity(0.0));
    let _ = window.set_visual_style(slot.health_dot, VisualStyle::default().with_opacity(0.0));
    window.set_motion_scalar(slot.flash_bar, PropertyKind::Opacity, 0.0);
    clear_numeric_cells(window, slot);
}

fn build_dimmed_text(val: &FormattedSpanText, style: TextStyle, dim_color: Color) -> TextContent {
    let mut content = TextContent::styled(val.text.clone(), style);
    if let Some(start) = val.dim_start
        && start < val.text.len()
    {
        content.spans.push(TextSpan {
            start,
            end: val.text.len(),
            color: Some(dim_color),
            font_weight: None,
            font_slant: None,
            underline: None,
        });
    }
    content
}

pub fn logical_row_height(theme: &Theme) -> f32 {
    theme.density.row_height.value().max(26.0)
}

pub fn effective_row_height(window: &Window, theme: &Theme) -> f32 {
    let dpr = window.scale().value().max(1.0);
    scale_logical_length(logical_row_height(theme), dpr).max(1.0) / dpr
}

fn row_vertical_span(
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
        slot_rect.origin.y.value() + (slot_idx as f32) * eff_row_h,
        eff_row_h,
    )
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= 0.25
        && (a.origin.y.value() - b.origin.y.value()).abs() <= 0.25
        && (a.size.width.value() - b.size.width.value()).abs() <= 0.25
        && (a.size.height.value() - b.size.height.value()).abs() <= 0.25
}

fn label_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Label, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn meta_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn micro_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Micro, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn numeric_cell_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color);
    ts.align = TextAlign::End;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn pct_pill_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color);
    ts.align = TextAlign::Center;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

fn numeric_micro_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Micro, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}
