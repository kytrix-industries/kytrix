use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::Window,
    color::Color,
    interaction::{PopupId, PopupSide},
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    tree::{FocusPolicy, NodeId, ScrollAxes, dirty::DirtyFlags},
};
use ui_kit::{
    controls::{
        AlertBanner, AlertTone, Badge, BadgeTone, Button, ButtonTone, CheckState, Checkbox,
        ColorPicker, Combobox, ContextMenu, Dialog, IconButton, MarkdownView, MenuItem, MenuTone,
        NumericInput, Popover, ProgressBar, RadioGroup, RadioOption, RatioBar, ScrollArea,
        ScrollAreaHandle, SegmentedControl, SegmentedOption, Select, SelectOption, Slider, Spinner,
        SplitPane, Switch, TabBar, TabItem, TabStyle, TextArea, TextInput, ToastItem, ToastStack,
        Tooltip, TreeItem, TreeView, VirtualList, VirtualListModel,
    },
    finance::{
        ArcGauge, CandlestickChartView, DataGrid, DataGridModel, DepthChartView, DepthPoint,
        DepthRow, DepthSide, FeedStatus, FeedStatusPill, GridColumn, MetricTile, NumericText,
        OhlcBar, SortDirection, Sparkline, TickerStat, TickerStrip, TreemapItem, TreemapTone,
        TreemapView,
    },
    kit::{
        CanvasRoot, ContentBox, EmptyState, GlassPanel, Icon, IconName, OverlayDirection,
        OverlayTransition, PanelHeader, Separator, Skeleton, UiContext, attach_row_motion,
        wire_click_handler,
    },
    theme::{ControlSize, Density, MarketColorScheme, SurfaceRole, TextRole, Theme, ThemeConfig},
};

const TITLEBAR_HEIGHT: f32 = 38.0;
const STATUSBAR_HEIGHT: f32 = 26.0;
const SIDEBAR_WIDTH: f32 = 216.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GallerySection {
    Overview,
    ButtonsToggles,
    InputsForms,
    SelectMenus,
    NavigationLayout,
    OverlaysFeedback,
    FinanceCharts,
}

impl GallerySection {
    const ALL: [Self; 7] = [
        Self::Overview,
        Self::ButtonsToggles,
        Self::InputsForms,
        Self::SelectMenus,
        Self::NavigationLayout,
        Self::OverlaysFeedback,
        Self::FinanceCharts,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview & Motion",
            Self::ButtonsToggles => "Buttons & Toggles",
            Self::InputsForms => "Inputs & Forms",
            Self::SelectMenus => "Select & Menus",
            Self::NavigationLayout => "Navigation & Layout",
            Self::OverlaysFeedback => "Overlays & Feedback",
            Self::FinanceCharts => "Finance & Charts",
        }
    }

    const fn icon(self) -> IconName {
        match self {
            Self::Overview => IconName::Sliders,
            Self::ButtonsToggles => IconName::CheckCircle,
            Self::InputsForms => IconName::Terminal,
            Self::SelectMenus => IconName::Filter,
            Self::NavigationLayout => IconName::Layers,
            Self::OverlaysFeedback => IconName::Bell,
            Self::FinanceCharts => IconName::Activity,
        }
    }

    const fn count(self) -> &'static str {
        match self {
            Self::Overview => "Lab",
            Self::ButtonsToggles => "6",
            Self::InputsForms => "5",
            Self::SelectMenus => "3",
            Self::NavigationLayout => "5",
            Self::OverlaysFeedback => "10",
            Self::FinanceCharts => "10",
        }
    }
}

#[derive(Clone, Debug)]
enum GalleryAction {
    SelectSection(GallerySection),
    ToggleMarketScheme,
    SetDensity(Density),
    ToggleReduceMotion,
    WindowMinimize,
    WindowToggleMaximize,
    WindowClose,
    ClickCounter(SmolStr),
    ToggleLoading,
    SetSegment(usize),
    CycleCheckbox(usize),
    ToggleSwitch(usize),
    SetRadio(usize),
    SetTextQuery(SmolStr),
    SetPassword(SmolStr),
    SetCapped(SmolStr),
    SetNumeric(SmolStr),
    SetNote(SmolStr),
    SetSlider(f32),
    SetColorIdx(usize),
    ToggleSelect,
    PickSelect(usize),
    DismissSelect,
    SetComboQuery(SmolStr),
    PickCombo(SmolStr),
    OpenContextMenu,
    PickContextMenu(SmolStr),
    DismissContextMenu,
    SetTab(usize),
    SetSplitRatio(f32),
    ToggleTreeBranch(SmolStr),
    SelectTreeItem(SmolStr),
    ScrollVirtualList(f32),
    OpenDialog,
    ConfirmDialog,
    CloseDialog,
    TogglePopover,
    ClosePopover,
    ToggleTooltip,
    PushToast(AlertTone),
    DismissToast(usize),
    DismissAlert,
    RestoreAlert,
    StepProgress,
    ToggleIndeterminate,
    ClickMarkdownLink(SmolStr),
    SortGrid(usize),
    SelectGridRow(usize),
    ScrollGrid(f32),
    ClickDepthRow(SmolStr),
    TriggerDepthFlash,
}

type ActionQueue = Rc<RefCell<Vec<GalleryAction>>>;

struct GridRowData {
    symbol: &'static str,
    last: f64,
    chg_pct: f64,
    vol_m: f64,
    funding_bps: f64,
}

struct ActiveDialogNodes {
    scrim: NodeId,
    modal: NodeId,
    pid: PopupId,
}

struct ActivePopupNode {
    node: NodeId,
    pid: PopupId,
}

struct GalleryApp {
    config: ThemeConfig,
    section: GallerySection,
    actions: ActionQueue,
    last_event: SmolStr,
    click_count: u32,
    button_loading: bool,
    segment_idx: usize,
    checkboxes: [CheckState; 3],
    checkbox_bounced: Option<usize>,
    switches: [bool; 2],
    switch_prev: [Option<bool>; 2],
    radio_idx: usize,
    text_query: SmolStr,
    password_val: SmolStr,
    capped_val: SmolStr,
    numeric_val: SmolStr,
    note_val: SmolStr,
    slider_val: f32,
    color_idx: usize,
    select_open: bool,
    select_idx: Option<usize>,
    select_trigger_node: Option<NodeId>,
    select_popup: Option<ActivePopupNode>,
    combo_query: SmolStr,
    combo_picked: SmolStr,
    combo_input_node: Option<NodeId>,
    refocus_combo_input: bool,
    context_menu_open: bool,
    context_menu_popup: Option<ActivePopupNode>,
    tab_idx: usize,
    split_ratio: f32,
    tree_expanded: [bool; 2],
    tree_selected: SmolStr,
    vlist_model: VirtualListModel,
    dialog_open: bool,
    dialog_nodes: Option<ActiveDialogNodes>,
    popover_open: bool,
    popover_trigger_node: Option<NodeId>,
    popover_nodes: Option<ActivePopupNode>,
    tooltip_open: bool,
    tooltip_trigger_node: Option<NodeId>,
    tooltip_nodes: Option<ActivePopupNode>,
    toasts: Vec<ToastItem>,
    toast_seq: u32,
    alert_visible: bool,
    progress_val: f32,
    progress_indeterminate: bool,
    grid_rows: Vec<GridRowData>,
    grid_sort_col: usize,
    grid_sort_dir: SortDirection,
    grid_model: DataGridModel,
    depth_flash_seq: u32,
    depth_flash_positive: bool,
    root_canvas: Option<NodeId>,
    drag_spacer: Option<NodeId>,
    maximize_btn: Option<NodeId>,
    content_scroll: Option<ScrollAreaHandle>,
    slider_badge_text: Option<NodeId>,
    split_subtitle_text: Option<NodeId>,
    telemetry_text: Option<NodeId>,
    pending_window_cmds: Vec<GalleryWindowCmd>,
    dirty: bool,
    saved_scroll_y: f32,
    last_section: GallerySection,
    last_frame_us: u64,
    last_motion_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GalleryWindowCmd {
    Minimize,
    ToggleMaximize,
    Close,
}

impl GalleryApp {
    fn new() -> Self {
        let config = ThemeConfig::default();
        Self {
            config,
            section: GallerySection::Overview,
            actions: Rc::new(RefCell::new(Vec::with_capacity(16))),
            last_event: SmolStr::new_static(
                "Ready · Hover, click, drag, type or press Tab to inspect Graphite & Warm Titanium motion",
            ),
            click_count: 0,
            button_loading: false,
            segment_idx: 0,
            checkboxes: [
                CheckState::Checked,
                CheckState::Indeterminate,
                CheckState::Unchecked,
            ],
            checkbox_bounced: None,
            switches: [true, false],
            switch_prev: [None, None],
            radio_idx: 0,
            text_query: SmolStr::new_static("BTC-PERP"),
            password_val: SmolStr::new_static("kytrix-pro-key"),
            capped_val: SmolStr::new_static("BTCUSDT"),
            numeric_val: SmolStr::new_static("94284.50"),
            note_val: SmolStr::new_static(
                "Scale in 0.25 BTC near 94,000 support.\nStop below 92,800.",
            ),
            slider_val: 0.68,
            color_idx: 0,
            select_open: false,
            select_idx: Some(0),
            select_trigger_node: None,
            select_popup: None,
            combo_query: SmolStr::new_static(""),
            combo_picked: SmolStr::new_static("BTC-PERP"),
            combo_input_node: None,
            refocus_combo_input: false,
            context_menu_open: false,
            context_menu_popup: None,
            tab_idx: 0,
            split_ratio: 0.42,
            tree_expanded: [true, true],
            tree_selected: SmolStr::new_static("btc"),
            vlist_model: VirtualListModel::uniform(1000, px(28.0), px(220.0)),
            dialog_open: false,
            dialog_nodes: None,
            popover_open: false,
            popover_trigger_node: None,
            popover_nodes: None,
            tooltip_open: false,
            tooltip_trigger_node: None,
            tooltip_nodes: None,
            toasts: vec![
                ToastItem::new("Order Filled · BTC-PERP", AlertTone::Success)
                    .detail("Bought 0.25 BTC @ 94,284.50"),
            ],
            toast_seq: 1,
            alert_visible: true,
            progress_val: 0.64,
            progress_indeterminate: false,
            grid_rows: vec![
                GridRowData {
                    symbol: "BTC-PERP",
                    last: 94_284.5,
                    chg_pct: 3.42,
                    vol_m: 1_842.6,
                    funding_bps: 1.08,
                },
                GridRowData {
                    symbol: "ETH-PERP",
                    last: 3_418.2,
                    chg_pct: 2.15,
                    vol_m: 912.4,
                    funding_bps: 0.84,
                },
                GridRowData {
                    symbol: "SOL-PERP",
                    last: 218.75,
                    chg_pct: -1.64,
                    vol_m: 540.9,
                    funding_bps: -0.32,
                },
                GridRowData {
                    symbol: "NVDA",
                    last: 142.80,
                    chg_pct: 4.18,
                    vol_m: 6_210.0,
                    funding_bps: 0.0,
                },
                GridRowData {
                    symbol: "HYPE-PERP",
                    last: 28.44,
                    chg_pct: 6.91,
                    vol_m: 318.2,
                    funding_bps: 2.45,
                },
                GridRowData {
                    symbol: "XRP-PERP",
                    last: 2.482,
                    chg_pct: -0.88,
                    vol_m: 412.5,
                    funding_bps: 0.12,
                },
            ],
            grid_sort_col: 2,
            grid_sort_dir: SortDirection::Descending,
            grid_model: DataGridModel::uniform(6, px(26.0), px(180.0)),
            depth_flash_seq: 0,
            depth_flash_positive: true,
            root_canvas: None,
            drag_spacer: None,
            maximize_btn: None,
            content_scroll: None,
            slider_badge_text: None,
            split_subtitle_text: None,
            telemetry_text: None,
            pending_window_cmds: Vec::new(),
            dirty: true,
            saved_scroll_y: 0.0,
            last_section: GallerySection::Overview,
            last_frame_us: 0,
            last_motion_only: false,
        }
    }

    fn theme(&self) -> Arc<Theme> {
        Theme::from_config(self.config)
    }

    fn sort_grid_rows(&mut self) {
        let dir = self.grid_sort_dir;
        let col = self.grid_sort_col;
        if dir == SortDirection::None {
            return;
        }
        self.grid_rows.sort_by(|a, b| {
            let ord = match col {
                0 => a.symbol.cmp(b.symbol),
                1 => a.last.total_cmp(&b.last),
                2 => a.chg_pct.total_cmp(&b.chg_pct),
                3 => a.vol_m.total_cmp(&b.vol_m),
                _ => a.funding_bps.total_cmp(&b.funding_bps),
            };
            match dir {
                SortDirection::Descending => ord.reverse(),
                _ => ord,
            }
        });
    }

    fn drain_actions(&mut self, window: &mut Window) -> bool {
        let queued: Vec<GalleryAction> = self.actions.borrow_mut().drain(..).collect();
        if queued.is_empty() {
            return false;
        }
        let theme = self.theme();
        let mut rebuild = false;
        for act in queued {
            match act {
                GalleryAction::SelectSection(sec) => {
                    if self.section != sec {
                        self.section = sec;
                        self.saved_scroll_y = 0.0;
                        self.dismiss_transient_overlays(window, &theme);
                        self.last_event = format_smolstr!("Section -> {}", sec.label());
                        rebuild = true;
                    }
                }
                GalleryAction::ToggleMarketScheme => {
                    self.config.market_scheme = match self.config.market_scheme {
                        MarketColorScheme::International => MarketColorScheme::Asia,
                        MarketColorScheme::Asia => MarketColorScheme::International,
                    };
                    self.last_event =
                        format_smolstr!("Market Scheme -> {:?}", self.config.market_scheme);
                    rebuild = true;
                }
                GalleryAction::SetDensity(d) => {
                    self.config.density = d;
                    self.last_event = format_smolstr!("Density -> {:?}", d);
                    rebuild = true;
                }
                GalleryAction::ToggleReduceMotion => {
                    self.config.reduce_motion = !self.config.reduce_motion;
                    window.timeline.set_reduce_motion(self.config.reduce_motion);
                    self.last_event = format_smolstr!(
                        "Reduce Motion -> {}",
                        if self.config.reduce_motion {
                            "ON"
                        } else {
                            "OFF"
                        }
                    );
                    rebuild = true;
                }
                GalleryAction::WindowMinimize => {
                    self.pending_window_cmds.push(GalleryWindowCmd::Minimize);
                }
                GalleryAction::WindowToggleMaximize => {
                    self.pending_window_cmds
                        .push(GalleryWindowCmd::ToggleMaximize);
                }
                GalleryAction::WindowClose => {
                    self.pending_window_cmds.push(GalleryWindowCmd::Close);
                }
                GalleryAction::ClickCounter(name) => {
                    self.click_count += 1;
                    self.last_event =
                        format_smolstr!("Button '{name}' clicked (#{})", self.click_count);
                    self.update_telemetry_text(window);
                }
                GalleryAction::ToggleLoading => {
                    self.button_loading = !self.button_loading;
                    self.last_event = format_smolstr!(
                        "Loading button -> {}",
                        if self.button_loading {
                            "Loading"
                        } else {
                            "Idle"
                        }
                    );
                    rebuild = true;
                }
                GalleryAction::SetSegment(idx) => {
                    self.segment_idx = idx;
                    self.last_event = format_smolstr!("SegmentedControl -> index {idx}");
                    rebuild = true;
                }
                GalleryAction::CycleCheckbox(idx) => {
                    if let Some(st) = self.checkboxes.get_mut(idx) {
                        *st = match *st {
                            CheckState::Unchecked => CheckState::Checked,
                            CheckState::Checked => CheckState::Indeterminate,
                            CheckState::Indeterminate => CheckState::Unchecked,
                        };
                        self.checkbox_bounced = Some(idx);
                        self.last_event = format_smolstr!("Checkbox #{idx} -> {:?}", *st);
                        rebuild = true;
                    }
                }
                GalleryAction::ToggleSwitch(idx) => {
                    if let Some(cur) = self.switches.get_mut(idx) {
                        let prev = *cur;
                        *cur = !prev;
                        self.switch_prev[idx] = Some(prev);
                        self.last_event =
                            format_smolstr!("Switch #{idx} -> {}", if *cur { "ON" } else { "OFF" });
                        rebuild = true;
                    }
                }
                GalleryAction::SetRadio(idx) => {
                    self.radio_idx = idx;
                    self.last_event = format_smolstr!("RadioGroup -> option #{idx}");
                    rebuild = true;
                }
                GalleryAction::SetTextQuery(val) => {
                    self.text_query = val.clone();
                    self.last_event = format_smolstr!("TextInput -> \"{val}\"");
                    self.update_telemetry_text(window);
                }
                GalleryAction::SetPassword(val) => {
                    self.password_val = val;
                    self.last_event = format_smolstr!(
                        "PasswordInput -> {} chars",
                        self.password_val.chars().count()
                    );
                    self.update_telemetry_text(window);
                }
                GalleryAction::SetCapped(val) => {
                    self.capped_val = val.clone();
                    self.last_event = format_smolstr!("CappedInput -> \"{val}\"");
                    self.update_telemetry_text(window);
                }
                GalleryAction::SetNumeric(val) => {
                    self.numeric_val = val.clone();
                    self.last_event = format_smolstr!("NumericInput -> {val}");
                    self.update_telemetry_text(window);
                }
                GalleryAction::SetNote(val) => {
                    self.note_val = val;
                    self.last_event = format_smolstr!(
                        "TextArea -> {} lines, {} bytes",
                        self.note_val.lines().count().max(1),
                        self.note_val.len()
                    );
                    self.update_telemetry_text(window);
                }
                GalleryAction::SetSlider(v) => {
                    self.slider_val = v;
                    let pct = format_smolstr!("{:.0}%", v * 100.0);
                    if let Some(txt) = self.slider_badge_text
                        && window.tree.is_alive(txt)
                        && window.texts.set_plain(txt, pct.clone())
                    {
                        window
                            .tree
                            .mark_dirty(txt, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                        window.mark_scene_dirty();
                    }
                    self.last_event = format_smolstr!("Slider -> {pct}");
                    self.update_telemetry_text(window);
                }
                GalleryAction::SetColorIdx(idx) => {
                    self.color_idx = idx;
                    self.last_event = format_smolstr!("ColorPicker -> swatch #{idx}");
                    rebuild = true;
                }
                GalleryAction::ToggleSelect => {
                    if self.select_open {
                        self.close_select_animated(window, &theme);
                        self.last_event = SmolStr::new_static("Select closed (Exit Motion)");
                    } else {
                        self.select_open = true;
                        self.last_event = SmolStr::new_static("Select opened (Enter Motion)");
                        rebuild = true;
                    }
                }
                GalleryAction::PickSelect(idx) => {
                    self.select_idx = Some(idx);
                    self.close_select_animated(window, &theme);
                    self.last_event = format_smolstr!("Select picked -> #{idx}");
                    rebuild = true;
                }
                GalleryAction::DismissSelect => {
                    self.close_select_animated(window, &theme);
                }
                GalleryAction::SetComboQuery(q) => {
                    self.combo_query = q.clone();
                    self.refocus_combo_input = true;
                    self.last_event = format_smolstr!("Combobox filter -> \"{q}\"");
                    rebuild = true;
                }
                GalleryAction::PickCombo(id) => {
                    self.combo_picked = id.clone();
                    self.last_event = format_smolstr!("Combobox selected -> {id}");
                    rebuild = true;
                }
                GalleryAction::OpenContextMenu => {
                    if self.context_menu_open {
                        self.close_context_menu_animated(window, &theme);
                    } else {
                        self.context_menu_open = true;
                        self.last_event = SmolStr::new_static("ContextMenu opened");
                        rebuild = true;
                    }
                }
                GalleryAction::PickContextMenu(id) => {
                    self.close_context_menu_animated(window, &theme);
                    self.last_event = format_smolstr!("ContextMenu action -> {id}");
                    self.update_telemetry_text(window);
                }
                GalleryAction::DismissContextMenu => {
                    self.close_context_menu_animated(window, &theme);
                }
                GalleryAction::SetTab(idx) => {
                    self.tab_idx = idx;
                    self.last_event = format_smolstr!("TabBar -> tab #{idx}");
                    rebuild = true;
                }
                GalleryAction::SetSplitRatio(r) => {
                    self.split_ratio = r;
                    let sub =
                        format_smolstr!("Ratio {:.0}% / {:.0}%", r * 100.0, (1.0 - r) * 100.0);
                    if let Some(txt) = self.split_subtitle_text
                        && window.tree.is_alive(txt)
                        && window.texts.set_plain(txt, sub)
                    {
                        window
                            .tree
                            .mark_dirty(txt, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                        window.mark_scene_dirty();
                    }
                    self.last_event = format_smolstr!("SplitPane ratio -> {:.0}%", r * 100.0);
                    self.update_telemetry_text(window);
                }
                GalleryAction::ToggleTreeBranch(id) => {
                    if id == "perp" {
                        self.tree_expanded[0] = !self.tree_expanded[0];
                    } else if id == "spot" {
                        self.tree_expanded[1] = !self.tree_expanded[1];
                    }
                    self.last_event = format_smolstr!("TreeView toggled '{id}'");
                    rebuild = true;
                }
                GalleryAction::SelectTreeItem(id) => {
                    self.tree_selected = id.clone();
                    self.last_event = format_smolstr!("TreeView selected '{id}'");
                    rebuild = true;
                }
                GalleryAction::ScrollVirtualList(dy) => {
                    if self.vlist_model.scroll_by(dy) {
                        rebuild = true;
                    }
                }
                GalleryAction::OpenDialog => {
                    if !self.dialog_open {
                        self.dialog_open = true;
                        self.mount_dialog_overlay(window, &theme);
                        self.last_event = SmolStr::new_static("Dialog opened (150ms Enter Motion)");
                        self.update_telemetry_text(window);
                    }
                }
                GalleryAction::ConfirmDialog => {
                    self.close_dialog_animated(window, &theme);
                    self.last_event = SmolStr::new_static("Dialog confirmed (110ms Exit Motion)");
                    self.update_telemetry_text(window);
                }
                GalleryAction::CloseDialog => {
                    self.close_dialog_animated(window, &theme);
                    self.last_event = SmolStr::new_static("Dialog dismissed (110ms Exit Motion)");
                    self.update_telemetry_text(window);
                }
                GalleryAction::TogglePopover => {
                    if self.popover_open {
                        self.close_popover_animated(window, &theme);
                        self.last_event = SmolStr::new_static("Popover dismissed (Exit Motion)");
                    } else {
                        self.popover_open = true;
                        self.mount_popover_overlay(window, &theme);
                        self.last_event = SmolStr::new_static("Popover opened (Enter Motion)");
                    }
                    self.update_telemetry_text(window);
                }
                GalleryAction::ClosePopover => {
                    self.close_popover_animated(window, &theme);
                    self.update_telemetry_text(window);
                }
                GalleryAction::ToggleTooltip => {
                    if self.tooltip_open {
                        self.close_tooltip_animated(window, &theme);
                        self.last_event = SmolStr::new_static("Tooltip hidden (Exit Motion)");
                    } else {
                        self.tooltip_open = true;
                        self.mount_tooltip_overlay(window, &theme);
                        self.last_event = SmolStr::new_static("Tooltip shown (Enter Motion)");
                    }
                    self.update_telemetry_text(window);
                }
                GalleryAction::PushToast(tone) => {
                    self.toast_seq += 1;
                    let n = self.toast_seq;
                    let title = match tone {
                        AlertTone::Success => format_smolstr!("Execution #{n} Filled"),
                        AlertTone::Info => format_smolstr!("Sync #{n} Complete"),
                        AlertTone::Warning => format_smolstr!("Latency Spike #{n}"),
                        AlertTone::Danger => format_smolstr!("Risk Guard #{n}"),
                    };
                    self.toasts.push(
                        ToastItem::new(title, tone)
                            .detail("Frosted overlay with top-weighted rim and slide motion"),
                    );
                    if self.toasts.len() > 3 {
                        self.toasts.remove(0);
                    }
                    self.last_event = format_smolstr!("Toast pushed (#{n})");
                    rebuild = true;
                }
                GalleryAction::DismissToast(idx) => {
                    if idx < self.toasts.len() {
                        self.toasts.remove(idx);
                        self.last_event = format_smolstr!("Toast #{idx} dismissed");
                        rebuild = true;
                    }
                }
                GalleryAction::DismissAlert => {
                    self.alert_visible = false;
                    self.last_event = SmolStr::new_static("AlertBanner dismissed");
                    rebuild = true;
                }
                GalleryAction::RestoreAlert => {
                    self.alert_visible = true;
                    self.last_event = SmolStr::new_static("AlertBanner restored");
                    rebuild = true;
                }
                GalleryAction::StepProgress => {
                    self.progress_val = if self.progress_val >= 0.95 {
                        0.15
                    } else {
                        (self.progress_val + 0.18).min(1.0)
                    };
                    self.last_event =
                        format_smolstr!("ProgressBar -> {:.0}%", self.progress_val * 100.0);
                    rebuild = true;
                }
                GalleryAction::ToggleIndeterminate => {
                    self.progress_indeterminate = !self.progress_indeterminate;
                    self.last_event = SmolStr::new_static("ProgressBar mode toggled");
                    rebuild = true;
                }
                GalleryAction::ClickMarkdownLink(url) => {
                    self.last_event = format_smolstr!("Markdown link -> {url}");
                    self.update_telemetry_text(window);
                }
                GalleryAction::SortGrid(col) => {
                    if self.grid_sort_col == col {
                        self.grid_sort_dir = match self.grid_sort_dir {
                            SortDirection::Descending => SortDirection::Ascending,
                            _ => SortDirection::Descending,
                        };
                    } else {
                        self.grid_sort_col = col;
                        self.grid_sort_dir = SortDirection::Descending;
                    }
                    self.sort_grid_rows();
                    self.last_event =
                        format_smolstr!("DataGrid sorted col #{col} ({:?})", self.grid_sort_dir);
                    rebuild = true;
                }
                GalleryAction::SelectGridRow(idx) => {
                    self.grid_model.selected_row = Some(idx);
                    if let Some(r) = self.grid_rows.get(idx) {
                        self.last_event = format_smolstr!("DataGrid row -> {}", r.symbol);
                    }
                    rebuild = true;
                }
                GalleryAction::ScrollGrid(dy) => {
                    let next = self.grid_model.scroll_y.value() + dy;
                    self.grid_model.scroll_to(px(next));
                    rebuild = true;
                }
                GalleryAction::ClickDepthRow(price) => {
                    self.last_event = format_smolstr!("DepthRow price selected -> {price}");
                    self.update_telemetry_text(window);
                }
                GalleryAction::TriggerDepthFlash => {
                    self.depth_flash_seq += 1;
                    self.depth_flash_positive = !self.depth_flash_positive;
                    self.last_event = SmolStr::new_static("DepthRow GPU tick flash triggered");
                    rebuild = true;
                }
            }
        }
        rebuild
    }

    fn dismiss_transient_overlays(&mut self, window: &mut Window, theme: &Theme) {
        self.close_dialog_animated(window, theme);
        self.close_popover_animated(window, theme);
        self.close_tooltip_animated(window, theme);
        self.close_select_animated(window, theme);
        self.close_context_menu_animated(window, theme);
    }

    fn close_dialog_animated(&mut self, window: &mut Window, theme: &Theme) {
        self.dialog_open = false;
        if let Some(d) = self.dialog_nodes.take() {
            Dialog::dismiss(window, d.scrim, Some(d.modal), d.pid, theme);
        }
    }

    fn close_popover_animated(&mut self, window: &mut Window, theme: &Theme) {
        self.popover_open = false;
        if let Some(p) = self.popover_nodes.take() {
            Popover::dismiss(window, p.node, p.pid, PopupSide::Bottom, theme);
        }
    }

    fn close_tooltip_animated(&mut self, window: &mut Window, theme: &Theme) {
        self.tooltip_open = false;
        if let Some(t) = self.tooltip_nodes.take() {
            Tooltip::dismiss(window, t.node, t.pid, PopupSide::Top, theme);
        }
    }

    fn close_select_animated(&mut self, window: &mut Window, theme: &Theme) {
        self.select_open = false;
        if let Some(p) = self.select_popup.take() {
            window.interaction.popups.close(p.pid);
            OverlayTransition::animate_exit_and_remove(
                window,
                p.node,
                theme,
                OverlayDirection::FromTop,
            );
        }
    }

    fn close_context_menu_animated(&mut self, window: &mut Window, theme: &Theme) {
        self.context_menu_open = false;
        if let Some(p) = self.context_menu_popup.take() {
            window.interaction.popups.close(p.pid);
            OverlayTransition::animate_exit_and_remove(
                window,
                p.node,
                theme,
                OverlayDirection::FromTop,
            );
        }
    }

    fn mount_dialog_overlay(&mut self, window: &mut Window, theme: &Arc<Theme>) {
        let root = window.tree.root();
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let q_ok = Rc::clone(&self.actions);
        let q_cancel = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let (scrim, modal, body, pid) = Dialog::new("Confirm Production Deployment")
            .description("This glass modal demonstrates 150ms EaseOut entrance and 110ms EaseIn pointer-transparent exit with smooth frosted backdrop fading.")
            .confirm_label("Deploy Now", ButtonTone::Primary)
            .cancel_label("Cancel")
            .width(px(420.0))
            .mount_full(
                &mut ctx,
                root,
                move || q_ok.borrow_mut().push(GalleryAction::ConfirmDialog),
                move || q_cancel.borrow_mut().push(GalleryAction::CloseDialog),
                Some(Box::new(move |_| {
                    q_dismiss.borrow_mut().push(GalleryAction::CloseDialog);
                })),
            );
        AlertBanner::new("Zero-Layout GPU Motion Active", AlertTone::Info)
            .detail("Click outside, press Escape, or click Cancel to watch the 110ms exit.")
            .mount(&mut ctx, body);
        self.dialog_nodes = Some(ActiveDialogNodes { scrim, modal, pid });
    }

    fn mount_popover_overlay(&mut self, window: &mut Window, theme: &Arc<Theme>) {
        let anchor = self
            .popover_trigger_node
            .and_then(|n| window.tree.geometry(n))
            .map(|g| g.world_rect)
            .unwrap_or_else(|| LogicalRect::new(px(360.0), px(220.0), px(120.0), px(28.0)));
        let root = window.tree.root();
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let q_dismiss = Rc::clone(&self.actions);
        let (node, pid) = Popover::new(anchor, px(260.0))
            .side(PopupSide::Bottom)
            .mount(
                &mut ctx,
                root,
                Some(Box::new(move |_| {
                    q_dismiss.borrow_mut().push(GalleryAction::ClosePopover);
                })),
            );
        ctx.mount_text(
            node,
            "Anchored Glass Popover",
            TextRole::PanelTitle,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        ctx.mount_text(
            node,
            "20px Dual-Kawase blur with continuous top rim, scale 0.97→1.0 + 4px directional slide.",
            TextRole::Meta,
            ctx.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        let q_close = Rc::clone(&self.actions);
        Button::new("Dismiss Popover")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, node, move || {
                q_close.borrow_mut().push(GalleryAction::ClosePopover);
            });
        self.popover_nodes = Some(ActivePopupNode { node, pid });
    }

    fn mount_tooltip_overlay(&mut self, window: &mut Window, theme: &Arc<Theme>) {
        let anchor = self
            .tooltip_trigger_node
            .and_then(|n| window.tree.geometry(n))
            .map(|g| g.world_rect)
            .unwrap_or_else(|| LogicalRect::new(px(520.0), px(220.0), px(120.0), px(28.0)));
        let root = window.tree.root();
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let (node, pid) = Tooltip::new("Graphite & Warm Titanium · Top-Rim Tooltip", anchor)
            .side(PopupSide::Top)
            .mount(&mut ctx, root);
        self.tooltip_nodes = Some(ActivePopupNode { node, pid });
    }

    fn update_telemetry_text(&self, window: &mut Window) {
        let Some(node) = self.telemetry_text else {
            return;
        };
        if !window.tree.is_alive(node) {
            return;
        }
        let mode = if self.last_motion_only {
            "GPU Motion-Only"
        } else {
            "Full Paint"
        };
        let active = window.timeline.active_count();
        let summary = format_smolstr!(
            "{}  |  Frame {}us ({mode})  |  Active Anims: {active}",
            self.last_event,
            self.last_frame_us
        );
        if let Some(mut content) = window.texts.get(node).cloned() {
            content.text = summary;
            content.version = content.version.wrapping_add(1);
            window.texts.set(node, content);
            window.mark_scene_dirty();
        }
    }

    fn sync_scrollbar_if_needed(&mut self, window: &mut Window) {
        if let Some(handle) = self.content_scroll {
            handle.sync_scrollbar(window);
        }
    }

    fn rebuild(&mut self, window: &mut Window) {
        if self.last_section == self.section
            && let Some(handle) = self.content_scroll
        {
            self.saved_scroll_y = window.scroll.offset(handle.viewport).y.value();
        } else {
            self.saved_scroll_y = 0.0;
        }
        self.last_section = self.section;

        let prev_select_anchor = self
            .select_trigger_node
            .and_then(|n| window.tree.geometry(n))
            .map(|g| g.world_rect)
            .unwrap_or_else(|| LogicalRect::new(px(280.0), px(150.0), px(180.0), px(28.0)));

        if let Some(root) = self.root_canvas.take()
            && window.tree.is_alive(root)
        {
            window.remove_node(root);
        }
        if let Some(p) = self.select_popup.take() {
            window.interaction.popups.close(p.pid);
            if window.tree.is_alive(p.node) {
                window.remove_node(p.node);
            }
        }
        if let Some(p) = self.context_menu_popup.take() {
            window.interaction.popups.close(p.pid);
            if window.tree.is_alive(p.node) {
                window.remove_node(p.node);
            }
        }
        self.drag_spacer = None;
        self.maximize_btn = None;
        self.select_trigger_node = None;
        self.popover_trigger_node = None;
        self.tooltip_trigger_node = None;
        self.combo_input_node = None;
        self.slider_badge_text = None;
        self.split_subtitle_text = None;

        let theme = self.theme();
        let mut ctx = UiContext::new(window, Arc::clone(&theme));

        let canvas = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column().fill());
        self.root_canvas = Some(canvas);

        self.mount_titlebar(&mut ctx, canvas);
        Separator::horizontal().mount(&mut ctx, canvas);

        let middle = ctx.mount_box(
            canvas,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );

        self.mount_sidebar(&mut ctx, middle);

        let stage_host = ctx.mount_box(
            middle,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0)),
            VisualStyle::default(),
        );
        let scroll_handle = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .mount_with_handle(&mut ctx, stage_host, None);
        self.content_scroll = Some(scroll_handle);
        let content = ctx.mount_box(
            scroll_handle.viewport,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::new(px(2.0), px(2.0), px(14.0), px(16.0)))
                .gap(px(0.0), px(12.0)),
            VisualStyle::default(),
        );

        match self.section {
            GallerySection::Overview => self.mount_overview_section(&mut ctx, content),
            GallerySection::ButtonsToggles => self.mount_buttons_toggles_section(&mut ctx, content),
            GallerySection::InputsForms => self.mount_inputs_forms_section(&mut ctx, content),
            GallerySection::SelectMenus => {
                self.mount_select_menus_section(&mut ctx, content, prev_select_anchor);
            }
            GallerySection::NavigationLayout => {
                self.mount_navigation_layout_section(&mut ctx, content);
            }
            GallerySection::OverlaysFeedback => {
                self.mount_overlays_feedback_section(&mut ctx, content);
            }
            GallerySection::FinanceCharts => self.mount_finance_charts_section(&mut ctx, content),
        }

        if let Some(st) = ctx.window.scroll.get_mut(scroll_handle.viewport) {
            st.offset.y = px(self.saved_scroll_y);
        }

        if !self.toasts.is_empty() {
            let q_toast = Rc::clone(&self.actions);
            ToastStack::new(self.toasts.clone())
                .animate_enter(false)
                .mount_with(&mut ctx, canvas, move |idx| {
                    q_toast.borrow_mut().push(GalleryAction::DismissToast(idx));
                });
        }

        Separator::horizontal().mount(&mut ctx, canvas);
        self.mount_statusbar(&mut ctx, canvas);

        self.checkbox_bounced = None;
        self.switch_prev = [None, None];
        self.dirty = false;
        if self.refocus_combo_input {
            self.refocus_combo_input = false;
            if let Some(combo_node) = self.combo_input_node {
                window
                    .interaction
                    .focus
                    .focus(&window.tree, combo_node, false);
                if let Some(ed) = window.editors.get_mut(&combo_node) {
                    ed.move_end(false);
                }
            }
        }
    }

    fn mount_titlebar(&mut self, ctx: &mut UiContext<'_>, parent: NodeId) {
        let p = ctx.theme.palette;
        let bar = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(TITLEBAR_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(10.0), px(0.0)))
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default().with_background(p.titlebar),
        );

        ctx.mount_text(
            bar,
            "KYTRIX UI KIT GALLERY",
            TextRole::PanelTitle,
            p.text_primary,
            LayoutStyle::default().flex_shrink(0.0),
        );
        Badge::new("WARM TITANIUM")
            .tone(BadgeTone::Accent)
            .live_dot(true)
            .mount(ctx, bar);

        let spacer = ctx.mount_box(
            bar,
            LayoutStyle::default()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(24.0)),
            VisualStyle::default(),
        );
        self.drag_spacer = Some(spacer);

        let q_mkt = Rc::clone(&self.actions);
        Button::new(match self.config.market_scheme {
            MarketColorScheme::International => "Intl",
            MarketColorScheme::Asia => "Asia",
        })
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .mount_with(ctx, bar, move || {
            q_mkt.borrow_mut().push(GalleryAction::ToggleMarketScheme);
        });

        let density_idx = match self.config.density {
            Density::Compact => 0,
            Density::Balanced => 1,
            Density::Comfortable => 2,
        };
        let q_den = Rc::clone(&self.actions);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("c", "Cpt"),
                SegmentedOption::new("b", "Bal"),
                SegmentedOption::new("f", "Comf"),
            ],
            density_idx,
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, bar, move |i| {
            let d = match i {
                0 => Density::Compact,
                2 => Density::Comfortable,
                _ => Density::Balanced,
            };
            q_den.borrow_mut().push(GalleryAction::SetDensity(d));
        });

        let q_rm = Rc::clone(&self.actions);
        Button::new(if self.config.reduce_motion {
            "Motion: Off"
        } else {
            "Motion: On"
        })
        .tone(if self.config.reduce_motion {
            ButtonTone::Danger
        } else {
            ButtonTone::Ghost
        })
        .size(ControlSize::Xs)
        .active(!self.config.reduce_motion)
        .mount_with(ctx, bar, move || {
            q_rm.borrow_mut().push(GalleryAction::ToggleReduceMotion);
        });

        Separator::vertical().margin(px(2.0)).mount(ctx, bar);

        let q_min = Rc::clone(&self.actions);
        IconButton::new(IconName::Minus, "Minimize")
            .size(ControlSize::Xs)
            .mount_with(ctx, bar, move || {
                q_min.borrow_mut().push(GalleryAction::WindowMinimize);
            });
        let q_max = Rc::clone(&self.actions);
        let max_btn = IconButton::new(IconName::Maximize, "Maximize")
            .size(ControlSize::Xs)
            .mount_with(ctx, bar, move || {
                q_max.borrow_mut().push(GalleryAction::WindowToggleMaximize);
            });
        self.maximize_btn = Some(max_btn);
        let q_cls = Rc::clone(&self.actions);
        IconButton::new(IconName::Close, "Close")
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, bar, move || {
                q_cls.borrow_mut().push(GalleryAction::WindowClose);
            });
    }

    fn mount_sidebar(&self, ctx: &mut UiContext<'_>, parent: NodeId) {
        let p = ctx.theme.palette;
        let nav = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(SIDEBAR_WIDTH))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::all(px(8.0)))
                    .gap(px(0.0), px(4.0)),
            )
            .mount(ctx, parent);

        ctx.mount_text(
            nav,
            "COMPONENT CATEGORIES",
            TextRole::Micro,
            p.text_muted,
            LayoutStyle::default().padding(LogicalEdges::xy(px(8.0), px(4.0))),
        );

        for sec in GallerySection::ALL {
            let active = self.section == sec;
            let rest_bg = if active {
                p.accent_soft
            } else {
                Color::TRANSPARENT
            };
            let mut vis = VisualStyle::default()
                .with_background(rest_bg)
                .with_radius(ctx.theme.radius.control);
            if active {
                vis = vis.with_border(px(1.0), p.accent_border);
            }
            let row = ctx.mount_box(
                nav,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(30.0))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(px(6.0), px(0.0)),
                vis,
            );
            ctx.set_cursor(row, Cursor::Pointer);
            ctx.set_focusable(row, FocusPolicy::TabStop);
            ctx.set_a11y(
                row,
                accesskit::Role::Tab,
                SmolStr::new_static(sec.label()),
                None,
            );
            attach_row_motion(ctx, row, rest_bg, false);
            let q = Rc::clone(&self.actions);
            wire_click_handler(ctx, row, false, move || {
                q.borrow_mut().push(GalleryAction::SelectSection(sec));
            });

            let left = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(7.0), px(0.0)),
                VisualStyle::default(),
            );
            let fg = if active { p.accent } else { p.text_primary };
            Icon::new(sec.icon())
                .size(px(13.0))
                .color(if active { p.accent } else { p.text_muted })
                .mount(ctx, left);
            ctx.mount_text(
                left,
                sec.label(),
                TextRole::Label,
                fg,
                LayoutStyle::default(),
            );
            Badge::new(sec.count())
                .tone(if active {
                    BadgeTone::Accent
                } else {
                    BadgeTone::Neutral
                })
                .mount(ctx, row);
        }

        ctx.mount_box(
            nav,
            LayoutStyle::default().flex_grow(1.0),
            VisualStyle::default(),
        );
        Separator::horizontal().margin(px(4.0)).mount(ctx, nav);
        ctx.mount_text(
            nav,
            "Tip: Press Tab to inspect keyboard-only 2px focus rings. Click does not show focus rings.",
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default().padding(LogicalEdges::xy(px(6.0), px(4.0))),
        );
    }

    fn mount_overview_section(&self, ctx: &mut UiContext<'_>, parent: NodeId) {
        let p = ctx.theme.palette;
        let hero = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .padding(LogicalEdges::all(px(14.0)))
                    .gap(px(0.0), px(10.0)),
            )
            .mount(ctx, parent);
        ctx.mount_text(
            hero,
            "Graphite & Warm Titanium · Material & Motion Lab",
            TextRole::Heading,
            p.text_primary,
            LayoutStyle::default(),
        );
        ctx.mount_text(
            hero,
            "Five-tier L0-L4 dark graphite hierarchy: frosted L1/L4 panels with continuous top-weighted perimeter rim + outer/inner shadows, flat matte L2 content fields, zero-blur L3 controls, and brushed Warm Titanium (#DDD6C7) primary actions running on ui_core's 144Hz MotionTable.",
            TextRole::Body,
            p.text_secondary,
            LayoutStyle::default(),
        );

        let cards_row = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );

        for (title, sub, blur, role) in [
            (
                "GlassPanel (14px Blur)",
                "L1 Frosted · Top Rim + Shadow",
                "r = 4px",
                SurfaceRole::GlassPanel,
            ),
            (
                "Content (0px Flat)",
                "L2 Opaque Matte · Flat Border",
                "r = 3px",
                SurfaceRole::Content,
            ),
            (
                "Control (0px Matte)",
                "L3 Elevated Matte · Crisp Rim",
                "r = 3px",
                SurfaceRole::Control,
            ),
            (
                "GlassOverlay (20px Blur)",
                "L4 Floating Modal & Popover",
                "r = 5px",
                SurfaceRole::GlassOverlay,
            ),
        ] {
            let card = ctx.mount_surface(
                cards_row,
                role,
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .padding(LogicalEdges::all(px(12.0)))
                    .gap(px(0.0), px(6.0)),
            );
            ctx.mount_text(
                card,
                title,
                TextRole::PanelTitle,
                p.text_primary,
                LayoutStyle::default(),
            );
            ctx.mount_text(
                card,
                sub,
                TextRole::Meta,
                p.text_secondary,
                LayoutStyle::default(),
            );
            Badge::new(blur).tone(BadgeTone::Accent).mount(ctx, card);
        }

        let lab = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("Interactive Tactile Playground")
            .subtitle("Hover, Hold Click, and Press Tab")
            .mount(ctx, lab);
        let body = ctx.mount_box(
            lab,
            LayoutStyle::default()
                .row()
                .wrap()
                .padding(LogicalEdges::all(px(12.0)))
                .align_center()
                .gap(px(8.0), px(8.0)),
            VisualStyle::default(),
        );
        for (lbl, tone) in [
            ("Default Matte", ButtonTone::Default),
            ("Primary Action", ButtonTone::Primary),
            ("Buy Market", ButtonTone::Buy),
            ("Sell Market", ButtonTone::Sell),
            ("Cancel Risk", ButtonTone::Danger),
            ("Ghost Subtle", ButtonTone::Ghost),
        ] {
            let q = Rc::clone(&self.actions);
            let name = SmolStr::new_static(lbl);
            Button::new(lbl)
                .tone(tone)
                .size(ControlSize::Md)
                .mount_with(ctx, body, move || {
                    q.borrow_mut()
                        .push(GalleryAction::ClickCounter(name.clone()));
                });
        }
        let q_dlg = Rc::clone(&self.actions);
        Button::new("Test Overlay Enter/Exit")
            .tone(ButtonTone::Primary)
            .leading_icon(IconName::Layers)
            .size(ControlSize::Md)
            .mount_with(ctx, body, move || {
                q_dlg.borrow_mut().push(GalleryAction::OpenDialog);
            });
    }

    fn mount_buttons_toggles_section(&self, ctx: &mut UiContext<'_>, parent: NodeId) {
        let btn_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("Buttons, IconButtons & SegmentedControl")
            .subtitle("Hover 110ms · Press 70ms · Loading & Disabled")
            .mount(ctx, btn_panel);
        let body = ctx.mount_box(
            btn_panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(10.0)),
            VisualStyle::default(),
        );

        let row_tones = ctx.mount_box(
            body,
            LayoutStyle::default()
                .row()
                .wrap()
                .align_center()
                .gap(px(8.0), px(8.0)),
            VisualStyle::default(),
        );
        for (lbl, tone) in [
            ("Primary", ButtonTone::Primary),
            ("Default", ButtonTone::Default),
            ("Secondary", ButtonTone::Secondary),
            ("Ghost", ButtonTone::Ghost),
            ("Buy", ButtonTone::Buy),
            ("Sell", ButtonTone::Sell),
            ("Danger", ButtonTone::Danger),
        ] {
            let q = Rc::clone(&self.actions);
            let tag = SmolStr::new_static(lbl);
            Button::new(lbl)
                .tone(tone)
                .mount_with(ctx, row_tones, move || {
                    q.borrow_mut()
                        .push(GalleryAction::ClickCounter(tag.clone()));
                });
        }
        Button::new("Disabled")
            .tone(ButtonTone::Default)
            .disabled(true)
            .mount(ctx, row_tones);
        let q_load = Rc::clone(&self.actions);
        Button::new(if self.button_loading {
            "Submitting..."
        } else {
            "Toggle Loading"
        })
        .tone(ButtonTone::Primary)
        .loading(self.button_loading)
        .mount_with(ctx, row_tones, move || {
            q_load.borrow_mut().push(GalleryAction::ToggleLoading);
        });
        if self.button_loading {
            let q_stop = Rc::clone(&self.actions);
            Button::new("Reset Loading")
                .tone(ButtonTone::Secondary)
                .size(ControlSize::Xs)
                .mount_with(ctx, row_tones, move || {
                    q_stop.borrow_mut().push(GalleryAction::ToggleLoading);
                });
        }

        let row_sizes = ctx.mount_box(
            body,
            LayoutStyle::default()
                .row()
                .wrap()
                .align_center()
                .gap(px(8.0), px(8.0)),
            VisualStyle::default(),
        );
        for (lbl, sz) in [
            ("XS Control", ControlSize::Xs),
            ("SM Control", ControlSize::Sm),
            ("MD Control", ControlSize::Md),
        ] {
            let q = Rc::clone(&self.actions);
            let tag = SmolStr::new_static(lbl);
            Button::new(lbl)
                .tone(ButtonTone::Default)
                .size(sz)
                .leading_icon(IconName::Sliders)
                .mount_with(ctx, row_sizes, move || {
                    q.borrow_mut()
                        .push(GalleryAction::ClickCounter(tag.clone()));
                });
        }
        for (ic, tone, lbl) in [
            (IconName::Settings, ButtonTone::Default, "Settings"),
            (IconName::Refresh, ButtonTone::Secondary, "Refresh"),
            (IconName::Bell, ButtonTone::Ghost, "Alerts"),
            (IconName::Pin, ButtonTone::Primary, "Pin"),
        ] {
            let q = Rc::clone(&self.actions);
            let tag = SmolStr::new_static(lbl);
            IconButton::new(ic, lbl)
                .tone(tone)
                .mount_with(ctx, row_sizes, move || {
                    q.borrow_mut()
                        .push(GalleryAction::ClickCounter(tag.clone()));
                });
        }

        let q_seg = Rc::clone(&self.actions);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("c", "Candlesticks"),
                SegmentedOption::new("d", "Orderbook Depth"),
                SegmentedOption::new("h", "Volume Heatmap"),
                SegmentedOption::new("f", "Funding"),
            ],
            self.segment_idx,
        )
        .size(ControlSize::Sm)
        .mount_with(ctx, body, move |i| {
            q_seg.borrow_mut().push(GalleryAction::SetSegment(i));
        });

        let tog_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("Checkbox, Switch & RadioGroup")
            .subtitle("SpringConfig::SNAPPY + Oklab Track Transition")
            .mount(ctx, tog_panel);
        let t_body = ctx.mount_box(
            tog_panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(12.0)),
            VisualStyle::default(),
        );

        let chk_row = ctx.mount_box(
            t_body,
            LayoutStyle::default()
                .row()
                .wrap()
                .align_center()
                .gap(px(16.0), px(8.0)),
            VisualStyle::default(),
        );
        for (idx, lbl) in ["Post-Only Maker", "Reduce-Only (Mixed)", "Hidden Iceberg"]
            .into_iter()
            .enumerate()
        {
            let q = Rc::clone(&self.actions);
            Checkbox::new(lbl, self.checkboxes[idx])
                .animate_bounce(self.checkbox_bounced == Some(idx))
                .mount_with(ctx, chk_row, move || {
                    q.borrow_mut().push(GalleryAction::CycleCheckbox(idx));
                });
        }
        Checkbox::new("Locked Option", CheckState::Checked)
            .disabled(true)
            .mount_with(ctx, chk_row, || {});

        let sw_row = ctx.mount_box(
            t_body,
            LayoutStyle::default()
                .row()
                .wrap()
                .align_center()
                .gap(px(18.0), px(8.0)),
            VisualStyle::default(),
        );
        for (idx, lbl) in ["Instrument Auto-Follow", "Sub-Millisecond Tick Flash"]
            .into_iter()
            .enumerate()
        {
            let q = Rc::clone(&self.actions);
            let mut sw = Switch::new(self.switches[idx]).label(lbl);
            if let Some(prev) = self.switch_prev[idx] {
                sw = sw.animate_from(prev);
            }
            sw.mount_with(ctx, sw_row, move || {
                q.borrow_mut().push(GalleryAction::ToggleSwitch(idx));
            });
        }

        let q_rad = Rc::clone(&self.actions);
        RadioGroup::new(
            vec![
                RadioOption::new("cross", "Cross Margin"),
                RadioOption::new("iso", "Isolated Margin"),
                RadioOption::new("pm", "Portfolio Margin"),
            ],
            self.radio_idx,
        )
        .mount_with(ctx, t_body, move |i| {
            q_rad.borrow_mut().push(GalleryAction::SetRadio(i));
        });
    }

    fn mount_inputs_forms_section(&mut self, ctx: &mut UiContext<'_>, parent: NodeId) {
        let p = ctx.theme.palette;
        let panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("TextInput, NumericInput & TextArea")
            .subtitle("TSF IME · Grapheme Caret/Selection · Clipboard · Max Length & Lines")
            .mount(ctx, panel);
        let body = ctx.mount_box(
            panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(10.0)),
            VisualStyle::default(),
        );

        let row1 = ctx.mount_box(
            body,
            LayoutStyle::default()
                .row()
                .wrap()
                .width_percent(1.0)
                .gap(px(10.0), px(8.0)),
            VisualStyle::default(),
        );
        let q_txt = Rc::clone(&self.actions);
        let q_sub = Rc::clone(&self.actions);
        TextInput::new(self.text_query.clone())
            .placeholder("Type symbol or Chinese IME...")
            .leading_icon(IconName::Search)
            .clearable(true)
            .width(px(260.0))
            .mount_with(
                ctx,
                row1,
                move |v| q_txt.borrow_mut().push(GalleryAction::SetTextQuery(v)),
                move |v| {
                    q_sub
                        .borrow_mut()
                        .push(GalleryAction::ClickCounter(format_smolstr!("Submit:{v}")));
                },
            );

        let q_pw = Rc::clone(&self.actions);
        TextInput::new(self.password_val.clone())
            .placeholder("API Secret Key")
            .leading_icon(IconName::Lock)
            .password(true)
            .width(px(220.0))
            .mount_with(
                ctx,
                row1,
                move |v| q_pw.borrow_mut().push(GalleryAction::SetPassword(v)),
                |_| {},
            );

        let q_cap = Rc::clone(&self.actions);
        TextInput::new(self.capped_val.clone())
            .placeholder("Max 16 graphemes...")
            .max_length(16)
            .show_count(true)
            .clearable(true)
            .width(px(220.0))
            .mount_with(
                ctx,
                row1,
                move |v| q_cap.borrow_mut().push(GalleryAction::SetCapped(v)),
                |_| {},
            );

        TextInput::new("invalid-addr")
            .invalid(true)
            .suffix("ERR")
            .width(px(180.0))
            .mount(ctx, row1);

        let q_num = Rc::clone(&self.actions);
        NumericInput::new(self.numeric_val.clone())
            .label("Limit Price (Type digits or ↑/↓ to Step ±0.5)")
            .placeholder("0.00")
            .unit("USDT")
            .step(0.5)
            .range(0.0, 500_000.0)
            .clearable(true)
            .width(px(280.0))
            .mount_with(ctx, body, move |v| {
                q_num.borrow_mut().push(GalleryAction::SetNumeric(v));
            });

        let q_note = Rc::clone(&self.actions);
        TextArea::new(self.note_val.clone())
            .placeholder("Execution notes (max 5 lines, 160 chars)...")
            .rows(4)
            .max_lines(5)
            .max_length(160)
            .show_count(true)
            .clearable(true)
            .width(px(480.0))
            .mount_with(ctx, body, move |v| {
                q_note.borrow_mut().push(GalleryAction::SetNote(v));
            });

        let panel2 = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("Slider & ColorPicker")
            .subtitle("Pointer Capture Scrubbing & Swatch Micro-Scale")
            .mount(ctx, panel2);
        let body2 = ctx.mount_box(
            panel2,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(12.0)),
            VisualStyle::default(),
        );

        let sl_row = ctx.mount_box(
            body2,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        let q_sl = Rc::clone(&self.actions);
        Slider::new(self.slider_val)
            .width(px(240.0))
            .label("Leverage Allocation")
            .mount_with(ctx, sl_row, move |v| {
                q_sl.borrow_mut().push(GalleryAction::SetSlider(v));
            });
        let slider_badge = Badge::new(format_smolstr!("{:.0}%", self.slider_val * 100.0))
            .tone(BadgeTone::Accent)
            .mount(ctx, sl_row);
        self.slider_badge_text = ctx.window.tree.last_child(slider_badge);

        let q_col = Rc::clone(&self.actions);
        let picker = ColorPicker::from_series(ctx, self.color_idx);
        let swatch_name = picker
            .swatches
            .get(self.color_idx)
            .map_or("Warm Titanium", |s| s.name);
        let col_row = ctx.mount_box(
            body2,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );
        picker.mount_with(ctx, col_row, move |i| {
            q_col.borrow_mut().push(GalleryAction::SetColorIdx(i));
        });
        ctx.mount_text(
            col_row,
            format_smolstr!("Selected Series: {swatch_name}"),
            TextRole::Meta,
            p.text_secondary,
            LayoutStyle::default(),
        );
    }

    fn mount_select_menus_section(
        &mut self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        select_anchor: LogicalRect,
    ) {
        let p = ctx.theme.palette;
        let panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("Select, Combobox & ContextMenu")
            .subtitle("Frosted Popups · Keyboard Arrows · Live Filtering")
            .mount(ctx, panel);
        let body = ctx.mount_box(
            panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(14.0)),
            VisualStyle::default(),
        );

        let top_row = ctx.mount_box(
            body,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        let q_tog = Rc::clone(&self.actions);
        let q_sel = Rc::clone(&self.actions);
        let q_dis = Rc::clone(&self.actions);
        let (trigger, popup) = Select::new(
            vec![
                SelectOption::new("binance", "Binance Perp").meta("0.02%"),
                SelectOption::new("okx", "OKX Swap").meta("0.02%"),
                SelectOption::new("hl", "Hyperliquid").meta("0.01%"),
                SelectOption::new("lb", "Longbridge US").meta("Stock"),
            ],
            self.select_idx,
        )
        .width(px(200.0))
        .open(self.select_open, select_anchor)
        .mount_interactive(
            ctx,
            top_row,
            move || q_tog.borrow_mut().push(GalleryAction::ToggleSelect),
            move |i| q_sel.borrow_mut().push(GalleryAction::PickSelect(i)),
            Some(Box::new(move |_| {
                q_dis.borrow_mut().push(GalleryAction::DismissSelect);
            })),
        );
        self.select_trigger_node = Some(trigger);
        if let Some((node, pid)) = popup {
            self.select_popup = Some(ActivePopupNode { node, pid });
        }

        let q_menu = Rc::clone(&self.actions);
        Button::new("Open ContextMenu")
            .tone(ButtonTone::Default)
            .leading_icon(IconName::Sliders)
            .mount_with(ctx, top_row, move || {
                q_menu.borrow_mut().push(GalleryAction::OpenContextMenu);
            });

        if self.context_menu_open {
            let root = ctx.root();
            let q_act = Rc::clone(&self.actions);
            let q_mdis = Rc::clone(&self.actions);
            let (mnode, mpid, _) = ContextMenu::new(
                vec![
                    MenuItem::Header(SmolStr::new_static("ORDER ACTIONS")),
                    MenuItem::action("buy", "Place Buy Limit")
                        .with_icon(IconName::ArrowUp)
                        .with_tone(MenuTone::Buy)
                        .with_shortcut("B"),
                    MenuItem::action("sell", "Place Sell Limit")
                        .with_icon(IconName::ArrowDown)
                        .with_tone(MenuTone::Sell)
                        .with_shortcut("S"),
                    MenuItem::Separator,
                    MenuItem::action("alert", "Create Alert")
                        .with_icon(IconName::Bell)
                        .with_shortcut("Alt+A"),
                    MenuItem::action("disabled", "Locked Action").with_disabled(true),
                    MenuItem::Separator,
                    MenuItem::action("flatten", "Close All Positions")
                        .with_icon(IconName::XCircle)
                        .with_tone(MenuTone::Danger),
                ],
                LogicalPoint::new(px(470.0), px(155.0)),
            )
            .mount_with(
                ctx,
                root,
                move |id| q_act.borrow_mut().push(GalleryAction::PickContextMenu(id)),
                Some(Box::new(move |_| {
                    q_mdis.borrow_mut().push(GalleryAction::DismissContextMenu);
                })),
            );
            self.context_menu_popup = Some(ActivePopupNode {
                node: mnode,
                pid: mpid,
            });
        }

        ctx.mount_text(
            body,
            format_smolstr!("Inline Combobox (Last Picked: {})", self.combo_picked),
            TextRole::Label,
            p.text_secondary,
            LayoutStyle::default(),
        );
        let q_cq = Rc::clone(&self.actions);
        let q_cs = Rc::clone(&self.actions);
        let (_, combo_input, _) = Combobox::new(
            self.combo_query.clone(),
            vec![
                SelectOption::new("BTC-PERP", "BTC-PERP").meta("Binance"),
                SelectOption::new("ETH-PERP", "ETH-PERP").meta("Binance"),
                SelectOption::new("SOL-PERP", "SOL-PERP").meta("Hyperliquid"),
                SelectOption::new("NVDA", "NVDA").meta("NASDAQ"),
                SelectOption::new("AAPL", "AAPL").meta("NASDAQ"),
            ],
        )
        .width(px(300.0))
        .mount_with(
            ctx,
            body,
            move |q| q_cq.borrow_mut().push(GalleryAction::SetComboQuery(q)),
            move |id| q_cs.borrow_mut().push(GalleryAction::PickCombo(id)),
        );
        self.combo_input_node = Some(combo_input);
    }

    fn mount_navigation_layout_section(&mut self, ctx: &mut UiContext<'_>, parent: NodeId) {
        let p = ctx.theme.palette;
        let tabs_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("TabBar (3 Styles · Arrow Key Roving)")
            .subtitle("Underline · Segmented · CompactPanel")
            .mount(ctx, tabs_panel);
        let tb_body = ctx.mount_box(
            tabs_panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(10.0)),
            VisualStyle::default(),
        );
        let items = vec![
            TabItem::new("pos", "Positions").badge("4"),
            TabItem::new("ord", "Open Orders").badge("12"),
            TabItem::new("fill", "Fills"),
            TabItem::new("fund", "Funding"),
        ];
        for style in [
            TabStyle::Underline,
            TabStyle::Segmented,
            TabStyle::CompactPanel,
        ] {
            let q = Rc::clone(&self.actions);
            TabBar::new(items.clone(), self.tab_idx)
                .style(style)
                .mount_with(ctx, tb_body, move |i| {
                    q.borrow_mut().push(GalleryAction::SetTab(i));
                });
        }

        let split_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        let (split_hdr, _) = PanelHeader::new("SplitPane (Drag Center Divider)")
            .subtitle(format_smolstr!(
                "Ratio {:.0}% / {:.0}%",
                self.split_ratio * 100.0,
                (1.0 - self.split_ratio) * 100.0
            ))
            .mount(ctx, split_panel);
        self.split_subtitle_text = ctx
            .window
            .tree
            .first_child(split_hdr)
            .and_then(|left| ctx.window.tree.last_child(left));
        let sp_host = ctx.mount_box(
            split_panel,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(120.0))
                .padding(LogicalEdges::all(px(8.0))),
            VisualStyle::default(),
        );
        let q_sp = Rc::clone(&self.actions);
        let (_, left_pane, _, right_pane) =
            SplitPane::horizontal(self.split_ratio).mount_with(ctx, sp_host, move |r| {
                q_sp.borrow_mut().push(GalleryAction::SetSplitRatio(r));
            });
        let l_box = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .padding(LogicalEdges::all(px(10.0))),
            )
            .mount(ctx, left_pane);
        ctx.mount_text(
            l_box,
            "Left Pane (Drag Sash →)",
            TextRole::Label,
            p.text_primary,
            LayoutStyle::default(),
        );
        let r_box = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .padding(LogicalEdges::all(px(10.0))),
            )
            .mount(ctx, right_pane);
        ctx.mount_text(
            r_box,
            "Right Pane (Or Focus Sash + ←/→)",
            TextRole::Label,
            p.text_secondary,
            LayoutStyle::default(),
        );

        let bottom_row = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );

        let tree_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().flex_grow(1.0))
            .mount(ctx, bottom_row);
        PanelHeader::new("TreeView")
            .subtitle("Click Branches to Collapse/Expand")
            .mount(ctx, tree_panel);
        let t_body = ctx.mount_box(
            tree_panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(8.0))),
            VisualStyle::default(),
        );
        let q_tt = Rc::clone(&self.actions);
        let q_ts = Rc::clone(&self.actions);
        TreeView::new(vec![
            TreeItem::branch(
                "perp",
                "Perpetual Futures",
                self.tree_expanded[0],
                vec![
                    TreeItem::leaf("btc", "BTC-PERP")
                        .with_meta("$94,284")
                        .with_selected(self.tree_selected == "btc"),
                    TreeItem::leaf("eth", "ETH-PERP")
                        .with_meta("$3,418")
                        .with_selected(self.tree_selected == "eth"),
                ],
            )
            .with_selected(self.tree_selected == "perp"),
            TreeItem::branch(
                "spot",
                "US Equities",
                self.tree_expanded[1],
                vec![
                    TreeItem::leaf("nvda", "NVDA")
                        .with_meta("$142.80")
                        .with_selected(self.tree_selected == "nvda"),
                ],
            )
            .with_selected(self.tree_selected == "spot"),
        ])
        .mount_with(
            ctx,
            t_body,
            move |id| q_tt.borrow_mut().push(GalleryAction::ToggleTreeBranch(id)),
            move |id| q_ts.borrow_mut().push(GalleryAction::SelectTreeItem(id)),
        );

        let vl_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().flex_grow(1.2))
            .mount(ctx, bottom_row);
        PanelHeader::new("VirtualList (1,000 Rows)")
            .subtitle("Scroll with Mouse Wheel")
            .mount(ctx, vl_panel);
        let vl_host = ctx.mount_box(
            vl_panel,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(220.0))
                .padding(LogicalEdges::all(px(6.0))),
            VisualStyle::default(),
        );
        let q_vl = Rc::clone(&self.actions);
        VirtualList::new("gallery virtual list")
            .interactive_rows(true)
            .mount(
                ctx,
                vl_host,
                &self.vlist_model,
                Some(Rc::new(RefCell::new(move |dy| {
                    q_vl.borrow_mut().push(GalleryAction::ScrollVirtualList(dy));
                }))),
                |c, slot, idx| {
                    let row = c.mount_box(
                        slot,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(28.0))
                            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                            .align_center()
                            .justify_between(),
                        VisualStyle::default(),
                    );
                    c.mount_text(
                        row,
                        format_smolstr!("Execution Tick #{:04}", idx + 1),
                        TextRole::Body,
                        c.theme.palette.text_primary,
                        LayoutStyle::default(),
                    );
                    c.mount_text(
                        row,
                        format_smolstr!("{:.2} USDT", 94_000.0 + (idx as f64) * 0.25),
                        TextRole::Numeric,
                        c.theme.market_color(idx.is_multiple_of(2)),
                        LayoutStyle::default(),
                    );
                },
            );
    }

    fn mount_overlays_feedback_section(&mut self, ctx: &mut UiContext<'_>, parent: NodeId) {
        let ov_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("Overlays (150ms Enter / 110ms Pointer-Transparent Exit)")
            .subtitle("Dialog · Popover · Tooltip · ToastStack")
            .mount(ctx, ov_panel);
        let ov_body = ctx.mount_box(
            ov_panel,
            LayoutStyle::default()
                .row()
                .wrap()
                .padding(LogicalEdges::all(px(12.0)))
                .align_center()
                .gap(px(8.0), px(8.0)),
            VisualStyle::default(),
        );
        let q_d = Rc::clone(&self.actions);
        Button::new("Open Glass Dialog")
            .tone(ButtonTone::Primary)
            .mount_with(ctx, ov_body, move || {
                q_d.borrow_mut().push(GalleryAction::OpenDialog);
            });
        let q_p = Rc::clone(&self.actions);
        let pop_btn = Button::new(if self.popover_open {
            "Close Popover"
        } else {
            "Toggle Popover"
        })
        .tone(ButtonTone::Default)
        .mount_with(ctx, ov_body, move || {
            q_p.borrow_mut().push(GalleryAction::TogglePopover);
        });
        self.popover_trigger_node = Some(pop_btn);
        let q_t = Rc::clone(&self.actions);
        let tip_btn = Button::new(if self.tooltip_open {
            "Hide Tooltip"
        } else {
            "Toggle Tooltip"
        })
        .tone(ButtonTone::Default)
        .mount_with(ctx, ov_body, move || {
            q_t.borrow_mut().push(GalleryAction::ToggleTooltip);
        });
        self.tooltip_trigger_node = Some(tip_btn);

        for (lbl, tone, btone) in [
            ("Push Success Toast", AlertTone::Success, ButtonTone::Buy),
            (
                "Push Warning Toast",
                AlertTone::Warning,
                ButtonTone::Secondary,
            ),
            ("Push Danger Toast", AlertTone::Danger, ButtonTone::Danger),
        ] {
            let q = Rc::clone(&self.actions);
            Button::new(lbl)
                .tone(btone)
                .size(ControlSize::Xs)
                .mount_with(ctx, ov_body, move || {
                    q.borrow_mut().push(GalleryAction::PushToast(tone));
                });
        }

        let fb_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("Badges, Alerts, Progress, Spinner, Skeleton & Markdown")
            .subtitle("Live Pulse · Indeterminate Shimmer · Clickable Links")
            .mount(ctx, fb_panel);
        let fb_body = ctx.mount_box(
            fb_panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(10.0)),
            VisualStyle::default(),
        );

        let b_row = ctx.mount_box(
            fb_body,
            LayoutStyle::default()
                .row()
                .wrap()
                .align_center()
                .gap(px(6.0), px(6.0)),
            VisualStyle::default(),
        );
        Badge::new("LIVE 144Hz")
            .tone(BadgeTone::Up)
            .live_dot(true)
            .pulse(true)
            .mount(ctx, b_row);
        Badge::new("ACCENT")
            .tone(BadgeTone::Accent)
            .mount(ctx, b_row);
        Badge::new("-2.40%").tone(BadgeTone::Down).mount(ctx, b_row);
        Badge::new("WARN")
            .tone(BadgeTone::Warning)
            .mount(ctx, b_row);
        Badge::new("DANGER")
            .tone(BadgeTone::Danger)
            .mount(ctx, b_row);
        Badge::new("INFO").tone(BadgeTone::Info).mount(ctx, b_row);
        Spinner::new(px(16.0)).mount(ctx, b_row);

        if self.alert_visible {
            let q_al = Rc::clone(&self.actions);
            AlertBanner::new("Dismissible Margin Notice", AlertTone::Warning)
                .detail("Click the close icon on the right to dismiss this AlertBanner.")
                .mount_with_close(ctx, fb_body, move || {
                    q_al.borrow_mut().push(GalleryAction::DismissAlert);
                });
        } else {
            let q_rst = Rc::clone(&self.actions);
            Button::new("Restore AlertBanner")
                .tone(ButtonTone::Secondary)
                .size(ControlSize::Xs)
                .mount_with(ctx, fb_body, move || {
                    q_rst.borrow_mut().push(GalleryAction::RestoreAlert);
                });
        }

        let prog_ctrl = ctx.mount_box(
            fb_body,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        let q_sp = Rc::clone(&self.actions);
        Button::new("Step Progress")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ctx, prog_ctrl, move || {
                q_sp.borrow_mut().push(GalleryAction::StepProgress);
            });
        let q_ind = Rc::clone(&self.actions);
        Button::new(if self.progress_indeterminate {
            "Determinate"
        } else {
            "Indeterminate"
        })
        .tone(ButtonTone::Secondary)
        .size(ControlSize::Xs)
        .mount_with(ctx, prog_ctrl, move || {
            q_ind.borrow_mut().push(GalleryAction::ToggleIndeterminate);
        });
        ProgressBar::new(self.progress_val)
            .tone(BadgeTone::Up)
            .indeterminate(self.progress_indeterminate)
            .mount(ctx, fb_body);
        RatioBar::new(0.64).mount(ctx, fb_body);

        let sk_row = ctx.mount_box(
            fb_body,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );
        let sk_col = ctx.mount_box(
            sk_row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .gap(px(0.0), px(6.0)),
            VisualStyle::default(),
        );
        Skeleton::new(px(180.0), px(12.0)).mount(ctx, sk_col);
        Skeleton::new(px(120.0), px(10.0)).mount(ctx, sk_col);
        let empty_wrap = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .padding(LogicalEdges::all(px(6.0))),
            )
            .mount(ctx, sk_row);
        EmptyState::new("No Open Alerts")
            .description("All risk monitors are green.")
            .mount(ctx, empty_wrap);

        let q_md = Rc::clone(&self.actions);
        MarkdownView::new(
            "### Release Notes (`ui_kit` 2.0)\n- **Graphite & Warm Titanium**: Top-weighted perimeter rim lighting with flat matte L2 content wells and zero-blur L3 controls.\n- **Interactive Links**: [Inspect Titanium Spec](https://kytrix.local/spec)\n\n| Layer | Blur | Radius |\n|---|---|---|\n| GlassPanel | 14px | 4px |\n| Content / Control | 0px | 3px |\n| GlassOverlay | 20px | 5px |",
        )
        .mount_with_links(ctx, fb_body, move |url| {
            q_md.borrow_mut().push(GalleryAction::ClickMarkdownLink(url));
        });
    }

    fn mount_finance_charts_section(&self, ctx: &mut UiContext<'_>, parent: NodeId) {
        let top = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );
        MetricTile::new("Portfolio NAV", "$1,482,910")
            .delta_pct(3.84)
            .subtitle("24h PnL: +$54,820")
            .mount(ctx, top);
        MetricTile::new("BTC Position", "0.00482000")
            .unit("BTC")
            .ratio(0.68)
            .subtitle("Entry $91,840.0")
            .mount(ctx, top);
        let gauge_panel = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(170.0))
                    .align_center()
                    .justify_center()
                    .padding(LogicalEdges::all(px(8.0))),
            )
            .mount(ctx, top);
        let p = ctx.theme.palette;
        ArcGauge::new(
            72,
            "GREED",
            px(140.0),
            px(94.0),
            [p.market_down, p.warning, p.text_muted, p.info, p.market_up],
        )
        .mount(ctx, gauge_panel);

        TickerStrip::new("BTC-PERP", "$94,284.5", 3.42)
            .badge("PERP")
            .stats(vec![
                TickerStat::new("ETH", "$3,418.2").color(ctx.theme.market_color(true)),
                TickerStat::new("SOL", "$218.75").color(ctx.theme.market_color(false)),
                TickerStat::new("24h VOL", "$28.4B").color(p.text_primary),
                TickerStat::new("FUNDING", "+0.0108%").color(ctx.theme.market_color(true)),
            ])
            .mount(ctx, parent);

        let pills = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .wrap()
                .align_center()
                .gap(px(8.0), px(6.0)),
            VisualStyle::default(),
        );
        FeedStatusPill::new(FeedStatus::Connected {
            latency_ms: 8,
            hz: 144,
        })
        .mount(ctx, pills);
        FeedStatusPill::new(FeedStatus::Reconnecting { attempt: 2, max: 5 }).mount(ctx, pills);
        FeedStatusPill::new(FeedStatus::Stale).mount(ctx, pills);
        FeedStatusPill::new(FeedStatus::Disconnected).mount(ctx, pills);

        let grid_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("Sortable DataGrid (Zero-Blur FlatRow)")
            .subtitle("Click Column Headers to Sort · Click Row to Select")
            .mount(ctx, grid_panel);
        let grid_host = ctx.mount_box(
            grid_panel,
            LayoutStyle::default().width_percent(1.0).height(px(190.0)),
            VisualStyle::default(),
        );
        let cols = [
            ("sym", "Symbol", 1.2, false),
            ("last", "Last Price", 1.0, true),
            ("chg", "24h Chg", 0.9, true),
            ("vol", "24h Vol ($M)", 1.0, true),
            ("fund", "Funding (bps)", 0.9, true),
        ]
        .into_iter()
        .enumerate()
        .map(|(idx, (id, lbl, flex, num))| {
            let mut c = GridColumn::new(id, lbl, flex);
            if num {
                c = c.numeric();
            }
            if idx == self.grid_sort_col {
                c = c.sort(self.grid_sort_dir);
            }
            c
        })
        .collect();
        let q_sort = Rc::clone(&self.actions);
        let q_row = Rc::clone(&self.actions);
        let q_gscr = Rc::clone(&self.actions);
        let rows_ref = &self.grid_rows;
        DataGrid::new(cols)
            .on_sort(move |col| q_sort.borrow_mut().push(GalleryAction::SortGrid(col)))
            .on_row_click(Some(Rc::new(RefCell::new(move |r| {
                q_row.borrow_mut().push(GalleryAction::SelectGridRow(r));
            }))))
            .on_scroll(Some(Rc::new(RefCell::new(move |dy| {
                q_gscr.borrow_mut().push(GalleryAction::ScrollGrid(dy));
            }))))
            .mount_virtual_with(
                ctx,
                grid_host,
                &self.grid_model,
                |_| ui_kit::finance::DataGridRowKind::Cells,
                |c, cell, row_idx, col_idx, _col| {
                    let Some(r) = rows_ref.get(row_idx) else {
                        return;
                    };
                    match col_idx {
                        0 => {
                            c.mount_text(
                                cell,
                                r.symbol,
                                TextRole::Label,
                                c.theme.palette.text_primary,
                                LayoutStyle::default(),
                            );
                        }
                        1 => {
                            NumericText::from_price(r.last, 2).mount(
                                c,
                                cell,
                                LayoutStyle::default(),
                            );
                        }
                        2 => {
                            NumericText::raw(format_smolstr!("{:+.2}%", r.chg_pct))
                                .color(c.theme.market_color(r.chg_pct >= 0.0))
                                .mount(c, cell, LayoutStyle::default());
                        }
                        3 => {
                            NumericText::raw(format_smolstr!("{:.1}M", r.vol_m))
                                .color(c.theme.palette.text_secondary)
                                .mount(c, cell, LayoutStyle::default());
                        }
                        _ => {
                            NumericText::raw(format_smolstr!("{:+.2}", r.funding_bps))
                                .color(c.theme.market_color(r.funding_bps >= 0.0))
                                .mount(c, cell, LayoutStyle::default());
                        }
                    }
                },
            );

        let mid = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );

        let ob_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().flex_grow(1.0))
            .mount(ctx, mid);
        let (_, ob_actions) = PanelHeader::new("DepthRow Ladder")
            .subtitle("Click Price · Trigger GPU Flash")
            .mount(ctx, ob_panel);
        let q_fl = Rc::clone(&self.actions);
        Button::new("Flash")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ctx, ob_actions, move || {
                q_fl.borrow_mut().push(GalleryAction::TriggerDepthFlash);
            });
        for (idx, (price, sz, tot, ratio, side)) in [
            ("94,287.0", "6.4100", "17.50", 0.92, DepthSide::Ask),
            ("94,285.5", "8.2200", "11.09", 0.68, DepthSide::Ask),
            ("94,284.0", "9.6800", "9.68", 0.74, DepthSide::Bid),
            ("94,282.5", "4.1500", "13.83", 0.52, DepthSide::Bid),
        ]
        .into_iter()
        .enumerate()
        {
            let mut row = DepthRow::new(price, sz, tot, ratio, side);
            if self.depth_flash_seq > 0 && idx == 2 {
                row = row.flash(self.depth_flash_positive);
            }
            let q_pr = Rc::clone(&self.actions);
            let p_str = SmolStr::new_static(price);
            row.mount_with(ctx, ob_panel, move || {
                q_pr.borrow_mut()
                    .push(GalleryAction::ClickDepthRow(p_str.clone()));
            });
        }

        let ch_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().flex_grow(1.3))
            .mount(ctx, mid);
        PanelHeader::new("Candlestick + Depth + Sparkline")
            .subtitle("Analytic Phosphor Micro-Glow")
            .mount(ctx, ch_panel);
        let ch_body = ctx.mount_box(
            ch_panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        let bars = [
            OhlcBar {
                open: 93_400.0,
                high: 93_720.0,
                low: 93_250.0,
                close: 93_650.0,
                volume: 420.0,
            },
            OhlcBar {
                open: 93_650.0,
                high: 93_890.0,
                low: 93_510.0,
                close: 93_580.0,
                volume: 310.0,
            },
            OhlcBar {
                open: 93_580.0,
                high: 94_020.0,
                low: 93_540.0,
                close: 93_980.0,
                volume: 580.0,
            },
            OhlcBar {
                open: 93_980.0,
                high: 94_250.0,
                low: 93_880.0,
                close: 94_190.0,
                volume: 640.0,
            },
            OhlcBar {
                open: 94_190.0,
                high: 94_380.0,
                low: 94_050.0,
                close: 94_284.5,
                volume: 720.0,
            },
        ];
        CandlestickChartView::new(&bars, px(360.0), px(120.0)).mount(ctx, ch_body);
        let bids = [
            DepthPoint {
                offset_norm: 0.08,
                cumulative_norm: 0.22,
            },
            DepthPoint {
                offset_norm: 0.45,
                cumulative_norm: 0.58,
            },
            DepthPoint {
                offset_norm: 0.92,
                cumulative_norm: 0.96,
            },
        ];
        let asks = [
            DepthPoint {
                offset_norm: 0.08,
                cumulative_norm: 0.20,
            },
            DepthPoint {
                offset_norm: 0.48,
                cumulative_norm: 0.62,
            },
            DepthPoint {
                offset_norm: 0.94,
                cumulative_norm: 0.98,
            },
        ];
        DepthChartView::new(&bids, &asks, px(360.0), px(72.0)).mount(ctx, ch_body);
        let spark = [91.0, 92.4, 92.1, 93.2, 93.8, 93.5, 94.3];
        Sparkline::new(&spark, true)
            .size(px(160.0), px(28.0))
            .mount(ctx, ch_body);

        let tm_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(ctx, parent);
        PanelHeader::new("TreemapView")
            .subtitle("Squarified Market Cap Heatmap")
            .mount(ctx, tm_panel);
        let tm_body = ctx.mount_box(
            tm_panel,
            LayoutStyle::default().padding(LogicalEdges::all(px(8.0))),
            VisualStyle::default(),
        );
        let tm_items = [
            TreemapItem {
                id: SmolStr::new_static("btc"),
                title: SmolStr::new_static("BTC"),
                subtitle: SmolStr::new_static("+3.42%"),
                weight: 48.0,
                tone: TreemapTone::Up,
            },
            TreemapItem {
                id: SmolStr::new_static("eth"),
                title: SmolStr::new_static("ETH"),
                subtitle: SmolStr::new_static("+2.15%"),
                weight: 26.0,
                tone: TreemapTone::Up,
            },
            TreemapItem {
                id: SmolStr::new_static("sol"),
                title: SmolStr::new_static("SOL"),
                subtitle: SmolStr::new_static("-1.64%"),
                weight: 16.0,
                tone: TreemapTone::Down,
            },
            TreemapItem {
                id: SmolStr::new_static("hype"),
                title: SmolStr::new_static("HYPE"),
                subtitle: SmolStr::new_static("+6.91%"),
                weight: 10.0,
                tone: TreemapTone::Up,
            },
        ];
        TreemapView::new(&tm_items, LogicalSize::new(px(860.0), px(120.0)))
            .mount(ctx, tm_body, None);
    }

    fn mount_statusbar(&mut self, ctx: &mut UiContext<'_>, parent: NodeId) {
        let p = ctx.theme.palette;
        let bar = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(STATUSBAR_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(12.0), px(0.0)))
                .align_center()
                .justify_between(),
            VisualStyle::default().with_background(p.titlebar),
        );
        let mode = if self.last_motion_only {
            "GPU Motion-Only"
        } else {
            "Full Paint"
        };
        let node = ctx.mount_text(
            bar,
            format_smolstr!(
                "{}  |  Frame {}us ({mode})",
                self.last_event,
                self.last_frame_us
            ),
            TextRole::Micro,
            p.text_secondary,
            LayoutStyle::default(),
        );
        self.telemetry_text = Some(node);
        ctx.mount_text(
            bar,
            "Tab: Focus Ring · Esc: Dismiss Overlays",
            TextRole::Micro,
            p.text_muted,
            LayoutStyle::default(),
        );
    }
}

#[cfg(windows)]
fn run_native_gallery() -> Result<(), ui_core::error::EngineError> {
    use std::time::Instant;

    use ui_core::{
        app::{App, FramePacer},
        math::LogicalSize,
        platform::{
            Dispatcher, PlatformWindow, WindowConfig,
            windows::{ChromeLayout, Win32Clipboard, Win32EventLoop, Win32Window},
        },
        render::{WgpuBackendMode, WgpuRenderer, WgpuSurfaceBackend},
    };

    let dispatcher = Dispatcher::new();
    let event_loop = Win32EventLoop::new(dispatcher)?;
    let mut os_window = Win32Window::create(&WindowConfig {
        title: String::from("Kytrix UI Kit Component Gallery"),
        size: LogicalSize::new(px(1360.0), px(880.0)),
        min_size: Some(LogicalSize::new(px(960.0), px(640.0))),
        max_size: None,
        resizable: true,
        decorated: false,
        borderless_chrome: true,
    })?;

    let (mut renderer, mut surface) =
        WgpuRenderer::new_for_window(&os_window, WgpuBackendMode::Auto, true)?;

    let mut app = App::new();
    let win_id = app.create_window(
        "Kytrix UI Kit Component Gallery",
        os_window.size(),
        os_window.scale_factor(),
    );
    os_window.set_dark_mode(true);
    let mut gallery = GalleryApp::new();

    if let Some(window) = app.window_mut(win_id) {
        window.set_clipboard(Box::new(Win32Clipboard::new(os_window.hwnd())));
        gallery.rebuild(window);
    }

    let mut pacer = FramePacer::new(os_window.refresh_rate_hz());
    let start_instant = Instant::now();
    let mut last_tick = start_instant;
    let mut last_cursor = Cursor::Default;

    loop {
        let alive = os_window.pump_with_live_resize(&event_loop, |size, scale| {
            let phys_w = (size.width.value() * scale.value()).round().max(1.0) as u32;
            let phys_h = (size.height.value() * scale.value()).round().max(1.0) as u32;
            surface.resize(renderer.device(), phys_w, phys_h);
            if let Some(window) = app.window_mut(win_id) {
                window.resize(size, scale);
                gallery.sync_scrollbar_if_needed(window);
            }
            let now_s = start_instant.elapsed().as_secs_f64();
            let mut backend = WgpuSurfaceBackend::new(&mut renderer, &mut surface);
            let _ = app.step_window_with(win_id, now_s, 0.0, &mut backend);
        });
        if !alive || os_window.close_requested() {
            break;
        }

        let inputs = os_window.drain_inputs();
        if let Some(window) = app.window_mut(win_id) {
            for input in &inputs {
                if let ui_core::event::InputKind::WindowResized { size, scale } = input {
                    window.resize(*size, *scale);
                    let phys_w = (size.width.value() * scale.value()).round().max(1.0) as u32;
                    let phys_h = (size.height.value() * scale.value()).round().max(1.0) as u32;
                    surface.resize(renderer.device(), phys_w, phys_h);
                } else if let ui_core::event::InputKind::WindowScaleChanged { scale } = input {
                    window.resize(os_window.size(), *scale);
                }
                let out = window.handle_input(input);
                if out.cursor != last_cursor {
                    last_cursor = out.cursor;
                    os_window.set_cursor(last_cursor);
                }
                if out.scroll_changed {
                    gallery.sync_scrollbar_if_needed(window);
                }
            }
            if gallery.drain_actions(window) || gallery.dirty {
                gallery.rebuild(window);
            }
        }

        let mut close_now = false;
        for cmd in gallery.pending_window_cmds.drain(..) {
            match cmd {
                GalleryWindowCmd::Minimize => os_window.minimize(),
                GalleryWindowCmd::ToggleMaximize => os_window.toggle_maximize(),
                GalleryWindowCmd::Close => close_now = true,
            }
        }
        if close_now {
            os_window.close();
            break;
        }

        let now = Instant::now();
        let dt_s = now.saturating_duration_since(last_tick).as_secs_f64();
        last_tick = now;
        let now_s = start_instant.elapsed().as_secs_f64();

        let mut backend = WgpuSurfaceBackend::new(&mut renderer, &mut surface);
        let outcome = app.step_window_with(win_id, now_s, dt_s, &mut backend)?;
        if !outcome.idle {
            gallery.last_frame_us = outcome.render_stats.frame_time_us;
            gallery.last_motion_only = outcome.motion_only_update;
            pacer.record_rendered(now_s, dt_s * 1000.0);
            if outcome.did_layout
                && let Some(window) = app.window_mut(win_id)
            {
                gallery.sync_scrollbar_if_needed(window);
            }
        } else {
            pacer.record_idle();
        }

        if let Some(window) = app.window(win_id) {
            let dpr = window.scale.value().max(1.0);
            let max_rect = gallery
                .maximize_btn
                .and_then(|n| window.tree.geometry(n))
                .map(|g| {
                    let (_, dev) = window.scale.snap_rect(g.world_rect);
                    [
                        dev.x0.value(),
                        dev.y0.value(),
                        dev.width().value(),
                        dev.height().value(),
                    ]
                });
            let drag_rects = gallery
                .drag_spacer
                .and_then(|n| window.tree.geometry(n))
                .map(|g| {
                    let (_, dev) = window.scale.snap_rect(g.world_rect);
                    vec![[
                        dev.x0.value(),
                        dev.y0.value(),
                        dev.width().value(),
                        dev.height().value(),
                    ]]
                })
                .unwrap_or_default();
            os_window.set_chrome_layout(ChromeLayout {
                titlebar_height: (TITLEBAR_HEIGHT * dpr).round() as i32,
                resize_border: (8.0 * dpr).round() as i32,
                maximize_button_rect: max_rect,
                drag_rects,
            });
            os_window.sync_ime_state(window.focused_editor_ime_snapshot().as_ref());
        }

        let needs_work = app
            .window(win_id)
            .is_some_and(ui_core::app::Window::needs_work);
        let now_after = start_instant.elapsed().as_secs_f64();
        if let Some(deadline) = pacer.next_deadline_s(now_after, !outcome.idle || needs_work) {
            let sleep_ms = ((deadline - now_after) * 1000.0).clamp(1.0, 16.0);
            event_loop.wait_for_events(Some(sleep_ms));
        } else {
            event_loop.wait_for_events(Some(250.0));
        }
    }

    Ok(())
}

#[cfg(not(windows))]
fn run_native_gallery() -> Result<(), ui_core::error::EngineError> {
    let mut gallery = GalleryApp::new();
    let mut headless =
        ui_core::headless::HeadlessApp::new(ui_core::headless::HeadlessBackend::WgpuAuto);
    let win = headless.create_window(
        "Kytrix UI Kit Component Gallery",
        ui_core::math::LogicalSize::new(px(1360.0), px(880.0)),
        ui_core::math::ScaleFactor::ONE,
    )?;
    if let Some(window) = headless.window_mut(win) {
        gallery.rebuild(window);
    }
    let _ = headless.step_window(win, 16.0)?;
    Ok(())
}

fn main() {
    if let Err(err) = run_native_gallery() {
        eprintln!("gallery exited with error: {err}");
        std::process::exit(1);
    }
}
