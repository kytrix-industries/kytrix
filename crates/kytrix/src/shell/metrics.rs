use ui_core::math::{LogicalPx, px};

pub(crate) const PAGE_MARGIN: LogicalPx = px(2.0);

pub(crate) const PANEL_GAP: LogicalPx = px(2.0);

pub(crate) const PANEL_BORDER: LogicalPx = px(1.0);

pub(crate) const PANEL_RADIUS: LogicalPx = px(4.0);

pub(crate) const TITLE_BAR_RADIUS: LogicalPx = px(6.0);

pub(crate) const TITLE_BAR_HEIGHT: LogicalPx = px(30.0);

pub(crate) const TITLE_BAR_PADDING: LogicalPx = px(3.0);

pub(crate) const TITLE_BAR_CONTROL: LogicalPx = px(24.0);

pub(crate) const TITLE_BAR_ICON: LogicalPx = px(16.0);

pub(crate) const CONTROL_GAP: LogicalPx = px(4.0);

pub(crate) const BAR_INSET: LogicalPx = px(4.0);

pub(crate) const BAR_INSET_MACOS: LogicalPx = px(78.0);

pub(crate) const BAR_RIGHT_INSET_MACOS: LogicalPx = px(12.0);

pub(crate) const PAGE_PADDING: LogicalPx = px(4.0);

pub(crate) const FOOTER_HEIGHT: LogicalPx = px(24.0);

pub(crate) const SIDEBAR_WIDTH: LogicalPx = px(280.0);

pub(crate) const SIDEBAR_PADDING: LogicalPx = px(6.0);

pub(crate) const SIDEBAR_GAP: LogicalPx = px(6.0);

pub(crate) const SIDEBAR_FUNCTION_HEIGHT: LogicalPx = px(40.0);

pub(crate) const SIDEBAR_DIVIDER_HEIGHT: LogicalPx = px(1.0);

pub(crate) const SIDEBAR_HEADER_HEIGHT: LogicalPx = px(20.0);

pub(crate) const SIDEBAR_TITLE_SIZE: LogicalPx = px(11.0);

pub(crate) const WORKSPACE_ROW_HEIGHT: LogicalPx = px(24.0);

pub(crate) const WORKSPACE_ROW_PADDING: LogicalPx = px(6.0);

pub(crate) const WORKSPACE_ROW_GAP: LogicalPx = px(2.0);

pub(crate) const WORKSPACE_ROW_RADIUS: LogicalPx = px(4.0);

pub(crate) const PANE_MIN_WIDTH: LogicalPx = px(120.0);

pub(crate) const PANE_COMPACT_WIDTH: LogicalPx = px(88.0);

pub(crate) const SPLIT_BAR_SIZE: LogicalPx = px(4.0);

pub(crate) const fn bar_inset() -> LogicalPx {
    if cfg!(target_os = "macos") {
        BAR_INSET_MACOS
    } else {
        BAR_INSET
    }
}

pub(crate) const fn bar_right_inset() -> Option<LogicalPx> {
    if cfg!(target_os = "macos") {
        Some(BAR_RIGHT_INSET_MACOS)
    } else {
        None
    }
}

pub(crate) const fn draws_system_buttons() -> bool {
    !cfg!(target_os = "macos")
}
