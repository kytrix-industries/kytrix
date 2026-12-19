use std::{cell::RefCell, rc::Rc, sync::Arc};

use data_core::{address::EvmAddress, decimal::Decimal};
use i18n::locale::Locale;
use market_model::{
    hyperliquid::HyperliquidOrderKind,
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{AlertBanner, AlertTone, BrandLoader},
        tabs::{TabBar, TabItem},
    },
    finance::{
        data_grid::{
            ColumnAlign, DataGrid, DataGridHandle, DataGridModel, DataGridRowKind, GridColumn,
            GridScrollCallback,
        },
        numeric::NumericText,
    },
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, TextRole},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::model::{
    DetailData, DetailSnapshot, DetailTab, DisplayPrecision, SpotBalanceRow, WalletError,
    format_absolute_time,
};

#[derive(Clone, Debug)]
pub enum DetailUiAction {
    Back,
    CopyAddress(EvmAddress),
    Refresh,
    SelectTab(DetailTab),
    Retry,
    Scroll(f32),
    SetScrollY(f32),
}

pub type DetailActionQueue = Rc<RefCell<Vec<DetailUiAction>>>;

pub struct DetailGridCache {
    handle: DataGridHandle,
    tab: DetailTab,
    narrow_table: bool,
    lang: Locale,
}

pub struct DetailUiCache {
    root: NodeId,
    content: NodeId,
    address: EvmAddress,
    tab: DetailTab,
    compact_tabs: bool,
    lang: Locale,
    had_error: bool,
    grid: Option<DetailGridCache>,
}

pub struct DetailRenderState<'a> {
    pub address: EvmAddress,
    pub tab: DetailTab,
    pub snapshot: Option<&'a Arc<DetailSnapshot>>,
    pub loading: bool,
    pub error: Option<&'a WalletError>,
    pub scroll_y: &'a mut f32,
    pub body_width: f32,
    pub body_height: f32,
    pub time_zone: UtcOffset,
    pub cache: &'a mut Option<DetailUiCache>,
    pub lang: &'a LanguageState,
    pub actions: &'a DetailActionQueue,
    pub dispatcher: &'a Dispatcher,
}

pub fn render_detail_page(
    ctx: &mut UiContext<'_>,
    body_slot: NodeId,
    state: &mut DetailRenderState<'_>,
) {
    let palette = ctx.theme.palette;
    let compact_tabs = state.body_width < 760.0;
    let lang_code = state.lang.current();
    let had_error = state.error.is_some();

    let cache_valid = state.cache.as_ref().is_some_and(|c| {
        ctx.window.is_alive(c.root)
            && ctx.window.is_alive(c.content)
            && c.address == state.address
            && c.tab == state.tab
            && c.compact_tabs == compact_tabs
            && c.lang == lang_code
            && c.had_error == had_error
    });

    if !cache_valid {
        ctx.clear_children(body_slot);
        let parent = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let header = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(36.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(10.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_group = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let back_actions = Rc::clone(state.actions);
        let back_wake = state.dispatcher.clone();
        IconButton::new(
            IconName::ArrowLeft,
            state.lang.text("widget.hyperliquid_wallet.back"),
        )
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .mount_with(ctx, left_group, move || {
            back_actions.borrow_mut().push(DetailUiAction::Back);
            back_wake.wake();
        });

        let mut addr_style = ctx
            .theme
            .text_style(TextRole::Numeric, palette.text_primary);
        addr_style.wrap = TextWrap::NoWrap;
        addr_style.overflow = TextOverflow::Ellipsis;
        addr_style.max_lines = Some(1);
        ctx.mount_text_styled(
            left_group,
            state.address.to_hex(),
            addr_style,
            LayoutStyle::default()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .flex_shrink(1.0),
        );

        let right_group = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );

        let copy_addr = state.address;
        let copy_actions = Rc::clone(state.actions);
        let copy_wake = state.dispatcher.clone();
        IconButton::new(
            IconName::Copy,
            state.lang.text("window.account.copy_wallet_address"),
        )
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .mount_with(ctx, right_group, move || {
            copy_actions
                .borrow_mut()
                .push(DetailUiAction::CopyAddress(copy_addr));
            copy_wake.wake();
        });

        let refresh_actions = Rc::clone(state.actions);
        let refresh_wake = state.dispatcher.clone();
        IconButton::new(
            IconName::Refresh,
            state.lang.text("widget.hyperliquid_wallet.refresh"),
        )
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .mount_with(ctx, right_group, move || {
            refresh_actions.borrow_mut().push(DetailUiAction::Refresh);
            refresh_wake.wake();
        });

        Separator::horizontal().mount(ctx, parent);

        let tab_items: Vec<TabItem> = DetailTab::ALL
            .into_iter()
            .map(|tab| {
                let full = state.lang.text(tab.label_key());
                let label = if compact_tabs {
                    compact_tab_label(&full)
                } else {
                    full
                };
                TabItem::new(tab.id(), label)
            })
            .collect();

        let tab_wrap = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ctx.theme.chrome.pane_header)
                .flex_shrink(0.0)
                .padding(LogicalEdges::new(px(8.0), px(4.0), px(8.0), px(0.0)))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let tab_actions = Rc::clone(state.actions);
        let tab_wake = state.dispatcher.clone();
        TabBar::new(tab_items, state.tab.index())
            .flush_bottom(true)
            .mount_with(ctx, tab_wrap, move |idx| {
                if let Some(tab) = DetailTab::from_index(idx) {
                    tab_actions
                        .borrow_mut()
                        .push(DetailUiAction::SelectTab(tab));
                    tab_wake.wake();
                }
            });

        Separator::horizontal().mount(ctx, parent);

        if let Some(error) = state.error
            && state.snapshot.is_some()
        {
            let banner_wrap = ctx.mount_box(
                parent,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::xy(px(8.0), px(4.0))),
                VisualStyle::default(),
            );
            let banner = AlertBanner::new(error.localize(state.lang), AlertTone::Danger)
                .mount(ctx, banner_wrap)
                .root();
            let retry_actions = Rc::clone(state.actions);
            let retry_wake = state.dispatcher.clone();
            Button::new(state.lang.text("common.retry"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(ctx, banner, move || {
                    retry_actions.borrow_mut().push(DetailUiAction::Retry);
                    retry_wake.wake();
                });
        }

        let content = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        *state.cache = Some(DetailUiCache {
            root: parent,
            content,
            address: state.address,
            tab: state.tab,
            compact_tabs,
            lang: lang_code,
            had_error,
            grid: None,
        });
    }

    let Some(cache) = state.cache.as_mut() else {
        return;
    };

    if let Some(error) = state.error
        && state.snapshot.is_none()
    {
        cache.grid = None;
        ctx.clear_children(cache.content);
        let err_wrap = ctx.mount_box(
            cache.content,
            LayoutStyle::default()
                .column()
                .fill()
                .align_center()
                .justify_center()
                .gap(px(0.0), px(10.0))
                .padding(LogicalEdges::all(px(16.0))),
            VisualStyle::default(),
        );
        EmptyState::new(error.localize(state.lang))
            .icon(Some(IconName::AlertTriangle))
            .mount(ctx, err_wrap);
        let retry_actions = Rc::clone(state.actions);
        let retry_wake = state.dispatcher.clone();
        Button::new(state.lang.text("common.retry"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, err_wrap, move || {
                retry_actions.borrow_mut().push(DetailUiAction::Retry);
                retry_wake.wake();
            });
        return;
    }

    let Some(snapshot) = state.snapshot else {
        cache.grid = None;
        ctx.clear_children(cache.content);
        if state.loading {
            let loading_wrap = ctx.mount_box(
                cache.content,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), px(8.0)),
                VisualStyle::default(),
            );
            BrandLoader::new(px(32.0)).mount(ctx, loading_wrap);
            ctx.mount_text(
                loading_wrap,
                state.lang.text("common.loading"),
                TextRole::Meta,
                palette.text_muted,
                LayoutStyle::default(),
            );
        }
        return;
    };

    let narrow_table = state.body_width < 640.0;
    let data_rows = row_count(state.tab, snapshot);
    let is_empty = data_rows == 0;
    let grid_rows = if is_empty { 1 } else { data_rows };
    let row_height = ctx.theme.chrome.row_height;
    let viewport_h = (state.body_height - 108.0).max(160.0);

    let mut model = DataGridModel::uniform(grid_rows, row_height, px(viewport_h));
    model.scroll_to(px(*state.scroll_y));
    *state.scroll_y = model.scroll_y.value();

    let empty_notice = state.lang.text("common.no_data");
    let tab = state.tab;
    let time_zone = state.time_zone;
    let lang = state.lang;

    let reuse_grid = cache.grid.as_ref().is_some_and(|g| {
        ctx.window.is_alive(g.handle.root())
            && g.tab == state.tab
            && g.narrow_table == narrow_table
            && g.lang == lang_code
    });

    if reuse_grid && let Some(grid_cache) = cache.grid.as_ref() {
        grid_cache.handle.sync_theme(ctx.window, &ctx.theme);
        grid_cache.handle.sync_rows(
            ctx,
            &model,
            |_row_idx| {
                if is_empty {
                    DataGridRowKind::SpanNotice(empty_notice.clone())
                } else {
                    DataGridRowKind::Cells
                }
            },
            |ctx, cell, row_idx, col_idx, col| {
                if is_empty {
                    return;
                }
                let display = cell_value(
                    tab,
                    snapshot,
                    row_idx,
                    col_idx,
                    narrow_table,
                    time_zone,
                    lang,
                );
                mount_display_cell(ctx, cell, &display, col.align);
            },
        );
        return;
    }

    ctx.clear_children(cache.content);
    let columns = build_columns(state.tab, narrow_table, state.lang);
    let scroll_cb: Option<GridScrollCallback> = {
        let actions = Rc::clone(state.actions);
        let wake = state.dispatcher.clone();
        Some(Rc::new(RefCell::new(move |delta_y: f32| {
            actions.borrow_mut().push(DetailUiAction::Scroll(delta_y));
            wake.wake();
        })))
    };
    let scroll_to_cb: Option<GridScrollCallback> = {
        let actions = Rc::clone(state.actions);
        let wake = state.dispatcher.clone();
        Some(Rc::new(RefCell::new(move |next_y: f32| {
            actions
                .borrow_mut()
                .push(DetailUiAction::SetScrollY(next_y));
            wake.wake();
        })))
    };

    let handle = DataGrid::new(columns)
        .on_scroll(scroll_cb)
        .on_scroll_to(scroll_to_cb)
        .mount(ctx, cache.content);
    handle.sync_rows(
        ctx,
        &model,
        |_row_idx| {
            if is_empty {
                DataGridRowKind::SpanNotice(empty_notice.clone())
            } else {
                DataGridRowKind::Cells
            }
        },
        |ctx, cell, row_idx, col_idx, col| {
            if is_empty {
                return;
            }
            let display = cell_value(
                tab,
                snapshot,
                row_idx,
                col_idx,
                narrow_table,
                time_zone,
                lang,
            );
            mount_display_cell(ctx, cell, &display, col.align);
        },
    );
    cache.grid = Some(DetailGridCache {
        handle,
        tab: state.tab,
        narrow_table,
        lang: lang_code,
    });
}

fn compact_tab_label(label: &str) -> SmolStr {
    let mut chars = label.chars();
    let prefix: String = chars.by_ref().take(6).collect();
    if chars.next().is_some() {
        SmolStr::new(prefix)
    } else {
        SmolStr::new(label)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CellTone {
    Default,
    Muted,
    Positive,
    Negative,
}

#[derive(Clone, Debug)]
struct DisplayCell {
    text: SmolStr,
    unit: Option<SmolStr>,
    tone: CellTone,
    numeric: bool,
}

impl DisplayCell {
    fn text(value: impl Into<SmolStr>) -> Self {
        Self {
            text: value.into(),
            unit: None,
            tone: CellTone::Default,
            numeric: false,
        }
    }

    fn numeric(value: impl Into<SmolStr>) -> Self {
        Self {
            text: value.into(),
            unit: None,
            tone: CellTone::Default,
            numeric: true,
        }
    }

    fn missing() -> Self {
        Self {
            text: SmolStr::new_static("-"),
            unit: None,
            tone: CellTone::Muted,
            numeric: false,
        }
    }

    const fn tone(mut self, tone: CellTone) -> Self {
        self.tone = tone;
        self
    }

    fn unit(mut self, unit: impl Into<SmolStr>) -> Self {
        self.unit = Some(unit.into());
        self
    }
}

fn mount_display_cell(
    ctx: &mut UiContext<'_>,
    cell: NodeId,
    display: &DisplayCell,
    align: ColumnAlign,
) {
    let palette = ctx.theme.palette;
    let color = match display.tone {
        CellTone::Default => palette.text_primary,
        CellTone::Muted => palette.text_muted,
        CellTone::Positive => palette.market_up,
        CellTone::Negative => palette.market_down,
    };
    let text_align = match align {
        ColumnAlign::Left => TextAlign::Start,
        ColumnAlign::Center => TextAlign::Center,
        ColumnAlign::Right => TextAlign::End,
    };

    if display.numeric {
        let mut numeric = NumericText::raw(display.text.clone())
            .color(color)
            .align(text_align);
        if let Some(unit) = &display.unit {
            numeric = numeric.unit(unit.clone());
        }
        let node = numeric.mount(
            ctx,
            cell,
            LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
        );
        if let Some(mut content) = ctx.window.text_content(node).cloned()
            && let Some(style) = content.style_override.as_mut()
        {
            style.wrap = TextWrap::NoWrap;
            style.overflow = TextOverflow::Ellipsis;
            style.max_lines = Some(1);
            ctx.window.set_text_content(node, content);
        }
        return;
    }

    let mut style = ctx.theme.text_style(TextRole::Body, color);
    style.align = text_align;
    style.wrap = TextWrap::NoWrap;
    style.overflow = TextOverflow::Ellipsis;
    style.max_lines = Some(1);
    ctx.mount_text_styled(
        cell,
        display.text.clone(),
        style,
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    );
}

fn build_columns(tab: DetailTab, narrow: bool, lang: &LanguageState) -> Vec<GridColumn> {
    if narrow {
        return match tab {
            DetailTab::Spot => vec![
                GridColumn::new("asset", lang.text("widget.hyperliquid_wallet.asset"), 1.0),
                GridColumn::new(
                    "quantity",
                    lang.text("widget.hyperliquid_wallet.quantity"),
                    1.3,
                )
                .numeric(),
                GridColumn::new("value", lang.text("widget.hyperliquid_wallet.value"), 1.2)
                    .numeric(),
            ],
            DetailTab::Perpetual => vec![
                GridColumn::new("coin", lang.text("widget.hyperliquid_wallet.coin"), 0.9),
                GridColumn::new("side", lang.text("widget.hyperliquid_wallet.side"), 0.8).center(),
                GridColumn::new(
                    "position_value",
                    lang.text("widget.hyperliquid_wallet.position_value"),
                    1.2,
                )
                .numeric(),
                GridColumn::new(
                    "unrealized_pnl",
                    lang.text("widget.hyperliquid_wallet.unrealized_pnl"),
                    1.2,
                )
                .numeric(),
            ],
            DetailTab::OpenOrders => vec![
                GridColumn::new("coin", lang.text("widget.hyperliquid_wallet.coin"), 0.9),
                GridColumn::new("side", lang.text("widget.hyperliquid_wallet.side"), 0.8).center(),
                GridColumn::new("price", lang.text("common.price"), 1.2).numeric(),
                GridColumn::new("time", lang.text("common.time"), 1.3).numeric(),
            ],
            DetailTab::Trades => vec![
                GridColumn::new("coin", lang.text("widget.hyperliquid_wallet.coin"), 0.9),
                GridColumn::new("side", lang.text("widget.hyperliquid_wallet.side"), 0.8).center(),
                GridColumn::new("price", lang.text("common.price"), 1.2).numeric(),
                GridColumn::new("time", lang.text("common.time"), 1.3).numeric(),
            ],
            DetailTab::HistoricalOrders => vec![
                GridColumn::new("coin", lang.text("widget.hyperliquid_wallet.coin"), 0.9),
                GridColumn::new("status", lang.text("widget.hyperliquid_wallet.status"), 1.1),
                GridColumn::new("price", lang.text("common.price"), 1.1).numeric(),
                GridColumn::new("time", lang.text("common.time"), 1.3).numeric(),
            ],
            DetailTab::Ledger => vec![
                GridColumn::new("coin", lang.text("widget.hyperliquid_wallet.coin"), 0.9),
                GridColumn::new("kind", lang.text("widget.hyperliquid_wallet.kind"), 1.1).center(),
                GridColumn::new(
                    "quantity",
                    lang.text("widget.hyperliquid_wallet.quantity"),
                    1.2,
                )
                .numeric(),
                GridColumn::new("time", lang.text("common.time"), 1.3).numeric(),
            ],
        };
    }

    match tab {
        DetailTab::Spot => vec![
            GridColumn::new("asset", lang.text("widget.hyperliquid_wallet.asset"), 1.0),
            GridColumn::new(
                "asset_share",
                lang.text("widget.hyperliquid_wallet.asset_share"),
                1.1,
            )
            .numeric(),
            GridColumn::new(
                "quantity",
                lang.text("widget.hyperliquid_wallet.quantity"),
                1.5,
            )
            .numeric(),
            GridColumn::new("value", lang.text("widget.hyperliquid_wallet.value"), 1.3).numeric(),
            GridColumn::new("price", lang.text("common.price"), 1.5).numeric(),
        ],
        DetailTab::Perpetual => vec![
            GridColumn::new("coin", lang.text("widget.hyperliquid_wallet.coin"), 0.8),
            GridColumn::new("side", lang.text("widget.hyperliquid_wallet.side"), 0.7).center(),
            GridColumn::new(
                "position_value",
                lang.text("widget.hyperliquid_wallet.position_value"),
                1.1,
            )
            .numeric(),
            GridColumn::new(
                "unrealized_pnl",
                lang.text("widget.hyperliquid_wallet.unrealized_pnl"),
                1.1,
            )
            .numeric(),
            GridColumn::new("entry", lang.text("widget.hyperliquid_wallet.entry"), 1.1).numeric(),
            GridColumn::new("mark", lang.text("widget.hyperliquid_wallet.mark"), 1.1).numeric(),
            GridColumn::new(
                "liquidation",
                lang.text("widget.hyperliquid_wallet.liquidation"),
                1.1,
            )
            .numeric(),
            GridColumn::new("margin", lang.text("widget.hyperliquid_wallet.margin"), 1.0).numeric(),
            GridColumn::new(
                "funding",
                lang.text("widget.hyperliquid_wallet.funding"),
                1.0,
            )
            .numeric(),
        ],
        DetailTab::OpenOrders => vec![
            GridColumn::new("coin", lang.text("widget.hyperliquid_wallet.coin"), 0.8),
            GridColumn::new(
                "collateral",
                lang.text("widget.hyperliquid_wallet.collateral"),
                0.8,
            ),
            GridColumn::new("side", lang.text("widget.hyperliquid_wallet.side"), 0.7).center(),
            GridColumn::new(
                "quantity",
                lang.text("widget.hyperliquid_wallet.quantity"),
                1.2,
            )
            .numeric(),
            GridColumn::new("value", lang.text("widget.hyperliquid_wallet.value"), 1.1).numeric(),
            GridColumn::new("price", lang.text("common.price"), 1.2).numeric(),
            GridColumn::new(
                "trigger_price",
                lang.text("widget.hyperliquid_wallet.trigger_price"),
                1.1,
            )
            .numeric(),
            GridColumn::new(
                "reduce_only",
                lang.text("widget.hyperliquid_wallet.reduce_only"),
                0.8,
            )
            .center(),
            GridColumn::new("time", lang.text("common.time"), 1.5).numeric(),
        ],
        DetailTab::Trades => vec![
            GridColumn::new("coin", lang.text("widget.hyperliquid_wallet.coin"), 0.8),
            GridColumn::new("side", lang.text("widget.hyperliquid_wallet.side"), 0.7).center(),
            GridColumn::new(
                "quantity",
                lang.text("widget.hyperliquid_wallet.quantity"),
                1.2,
            )
            .numeric(),
            GridColumn::new(
                "position",
                lang.text("widget.hyperliquid_wallet.position"),
                1.1,
            )
            .numeric(),
            GridColumn::new("price", lang.text("common.price"), 1.2).numeric(),
            GridColumn::new(
                "realized_pnl",
                lang.text("widget.hyperliquid_wallet.realized_pnl"),
                1.1,
            )
            .numeric(),
            GridColumn::new("fee", lang.text("widget.hyperliquid_wallet.fee"), 1.1).numeric(),
            GridColumn::new("time", lang.text("common.time"), 1.5).numeric(),
        ],
        DetailTab::HistoricalOrders => vec![
            GridColumn::new("coin", lang.text("widget.hyperliquid_wallet.coin"), 0.8),
            GridColumn::new("side", lang.text("widget.hyperliquid_wallet.side"), 0.7).center(),
            GridColumn::new(
                "quantity",
                lang.text("widget.hyperliquid_wallet.quantity"),
                1.2,
            )
            .numeric(),
            GridColumn::new("value", lang.text("widget.hyperliquid_wallet.value"), 1.1).numeric(),
            GridColumn::new("price", lang.text("common.price"), 1.1).numeric(),
            GridColumn::new(
                "trigger_price",
                lang.text("widget.hyperliquid_wallet.trigger_price"),
                1.1,
            )
            .numeric(),
            GridColumn::new(
                "reduce_only",
                lang.text("widget.hyperliquid_wallet.reduce_only"),
                0.8,
            )
            .center(),
            GridColumn::new("status", lang.text("widget.hyperliquid_wallet.status"), 1.0),
            GridColumn::new("time", lang.text("common.time"), 1.5).numeric(),
        ],
        DetailTab::Ledger => vec![
            GridColumn::new("coin", lang.text("widget.hyperliquid_wallet.coin"), 1.0),
            GridColumn::new("kind", lang.text("widget.hyperliquid_wallet.kind"), 1.3).center(),
            GridColumn::new(
                "quantity",
                lang.text("widget.hyperliquid_wallet.quantity"),
                1.4,
            )
            .numeric(),
            GridColumn::new("value", lang.text("widget.hyperliquid_wallet.value"), 1.4).numeric(),
            GridColumn::new("time", lang.text("common.time"), 1.6).numeric(),
        ],
    }
}

fn row_count(tab: DetailTab, snapshot: &DetailSnapshot) -> usize {
    match (tab, &snapshot.data) {
        (DetailTab::Spot, DetailData::Spot(data)) => data.rows.len(),
        (DetailTab::Perpetual, DetailData::Perpetual(state)) => state.positions.len(),
        (DetailTab::OpenOrders, DetailData::OpenOrders(orders)) => orders.len(),
        (DetailTab::Trades, DetailData::Trades(fills)) => fills.len(),
        (DetailTab::HistoricalOrders, DetailData::HistoricalOrders(orders)) => orders.len(),
        (DetailTab::Ledger, DetailData::Ledger(events)) => events.len(),
        _ => 0,
    }
}

fn cell_value(
    tab: DetailTab,
    snapshot: &DetailSnapshot,
    row: usize,
    col: usize,
    narrow: bool,
    time_zone: UtcOffset,
    lang: &LanguageState,
) -> DisplayCell {
    let mapped_col = if narrow {
        match (tab, col) {
            (DetailTab::Spot, 0) => 0,
            (DetailTab::Spot, 1) => 2,
            (DetailTab::Spot, 2) => 3,
            (DetailTab::Perpetual, c) => c,
            (DetailTab::OpenOrders, 0) => 0,
            (DetailTab::OpenOrders, 1) => 2,
            (DetailTab::OpenOrders, 2) => 5,
            (DetailTab::OpenOrders, 3) => 8,
            (DetailTab::Trades, 0) => 0,
            (DetailTab::Trades, 1) => 1,
            (DetailTab::Trades, 2) => 4,
            (DetailTab::Trades, 3) => 7,
            (DetailTab::HistoricalOrders, 0) => 0,
            (DetailTab::HistoricalOrders, 1) => 7,
            (DetailTab::HistoricalOrders, 2) => 4,
            (DetailTab::HistoricalOrders, 3) => 8,
            (DetailTab::Ledger, 0) => 0,
            (DetailTab::Ledger, 1) => 1,
            (DetailTab::Ledger, 2) => 2,
            (DetailTab::Ledger, 3) => 4,
            _ => return DisplayCell::missing(),
        }
    } else {
        col
    };

    match tab {
        DetailTab::Spot => spot_cell(snapshot, row, mapped_col, lang),
        DetailTab::Perpetual => perpetual_cell(snapshot, row, mapped_col, lang),
        DetailTab::OpenOrders => open_order_cell(snapshot, row, mapped_col, time_zone, lang),
        DetailTab::Trades => trade_cell(snapshot, row, mapped_col, time_zone, lang),
        DetailTab::HistoricalOrders => {
            historical_order_cell(snapshot, row, mapped_col, time_zone, lang)
        }
        DetailTab::Ledger => ledger_cell(snapshot, row, mapped_col, time_zone, lang),
    }
}

fn spot_cell(
    snapshot: &DetailSnapshot,
    row: usize,
    col: usize,
    lang: &LanguageState,
) -> DisplayCell {
    let DetailData::Spot(data) = &snapshot.data else {
        return DisplayCell::missing();
    };
    let Some(entry) = data.rows.get(row) else {
        return DisplayCell::missing();
    };
    let precision = &snapshot.precision;
    match col {
        0 => DisplayCell::text(precision.asset_label(entry.asset.as_str(), lang)),
        1 => entry
            .asset_share
            .clone()
            .map_or_else(DisplayCell::missing, DisplayCell::numeric),
        2 => asset_qty_cell(precision, entry.asset.as_str(), entry.total, lang).tone(
            if entry.total.is_sign_negative() {
                CellTone::Negative
            } else {
                CellTone::Default
            },
        ),
        3 => entry.value.map_or_else(DisplayCell::missing, |val| {
            DisplayCell::numeric(precision.format_money(val)).tone(if val.is_sign_negative() {
                CellTone::Negative
            } else {
                CellTone::Default
            })
        }),
        4 => entry.price.map_or_else(DisplayCell::missing, |price| {
            balance_price_cell(precision, entry, price, lang)
        }),
        _ => DisplayCell::missing(),
    }
}

fn perpetual_cell(
    snapshot: &DetailSnapshot,
    row: usize,
    col: usize,
    lang: &LanguageState,
) -> DisplayCell {
    let DetailData::Perpetual(state) = &snapshot.data else {
        return DisplayCell::missing();
    };
    let Some(pos) = state.positions.get(row) else {
        return DisplayCell::missing();
    };
    let precision = &snapshot.precision;
    let has_pnl =
        pos.entry_price.is_some() && pos.mark_price.is_some() || !pos.unrealized_pnl.is_zero();
    match col {
        0 => DisplayCell::text(precision.listing_label(&pos.listing)),
        1 => match pos.side {
            PositionSide::Long => DisplayCell::text(lang.text("widget.hyperliquid_wallet.long"))
                .tone(CellTone::Positive),
            PositionSide::Short => DisplayCell::text(lang.text("widget.hyperliquid_wallet.short"))
                .tone(CellTone::Negative),
        },
        2 => money_amount_cell(precision, pos.position_value),
        3 => {
            if has_pnl {
                let pnl = pos.unrealized_pnl;
                DisplayCell::numeric(precision.format_money_profit(pnl)).tone(signed_tone(pnl))
            } else {
                DisplayCell::missing()
            }
        }
        4 => optional_price_cell(precision, &pos.listing, pos.entry_price, lang),
        5 => optional_price_cell(precision, &pos.listing, pos.mark_price, lang),
        6 => optional_price_cell(precision, &pos.listing, pos.liquidation_price, lang),
        7 => money_amount_cell(precision, pos.margin),
        8 => {
            let funding = pos.funding_since_open;
            DisplayCell::numeric(precision.format_money_profit(funding)).tone(signed_tone(funding))
        }
        _ => DisplayCell::missing(),
    }
}

fn open_order_cell(
    snapshot: &DetailSnapshot,
    row: usize,
    col: usize,
    time_zone: UtcOffset,
    lang: &LanguageState,
) -> DisplayCell {
    let DetailData::OpenOrders(orders) = &snapshot.data else {
        return DisplayCell::missing();
    };
    let Some(order) = orders.get(row) else {
        return DisplayCell::missing();
    };
    let precision = &snapshot.precision;
    match col {
        0 => DisplayCell::text(precision.listing_label(&order.listing)),
        1 => DisplayCell::text(precision.listing_collateral_label(&order.listing)),
        2 => side_cell(order.side, lang),
        3 => market_qty_cell(precision, &order.listing, order.quantity),
        4 => money_amount_cell(precision, order.quantity.checked_mul(order.price)),
        5 => market_price_cell(precision, &order.listing, order.price, lang),
        6 => trigger_price(&order.kind).map_or_else(DisplayCell::missing, |price| {
            market_price_cell(precision, &order.listing, price, lang)
        }),
        7 => bool_cell(order.reduce_only, lang),
        8 => DisplayCell::numeric(format_absolute_time(order.timestamp.as_i64(), time_zone))
            .tone(CellTone::Muted),
        _ => DisplayCell::missing(),
    }
}

fn trade_cell(
    snapshot: &DetailSnapshot,
    row: usize,
    col: usize,
    time_zone: UtcOffset,
    lang: &LanguageState,
) -> DisplayCell {
    let DetailData::Trades(fills) = &snapshot.data else {
        return DisplayCell::missing();
    };
    let Some(fill) = fills.get(row) else {
        return DisplayCell::missing();
    };
    let precision = &snapshot.precision;
    match col {
        0 => DisplayCell::text(precision.listing_label(&fill.listing)),
        1 => side_cell(fill.side, lang),
        2 => market_qty_cell(precision, &fill.listing, fill.quantity),
        3 => precision
            .format_listing_quantity(&fill.listing, fill.start_position)
            .map_or_else(
                |_| DisplayCell::missing(),
                |formatted| {
                    DisplayCell::numeric(formatted).tone(
                        if fill.start_position.is_sign_negative() {
                            CellTone::Negative
                        } else {
                            CellTone::Positive
                        },
                    )
                },
            ),
        4 => market_price_cell(precision, &fill.listing, fill.price, lang),
        5 => {
            let pnl = fill.closed_pnl;
            DisplayCell::numeric(precision.format_money_profit(pnl)).tone(signed_tone(pnl))
        }
        6 => {
            let fee = fill.fee;
            DisplayCell::numeric(precision.format_money_profit(fee))
                .unit(precision.asset_label(fill.fee_token.as_str(), lang))
                .tone(signed_tone(fee))
        }
        7 => DisplayCell::numeric(format_absolute_time(fill.timestamp.as_i64(), time_zone))
            .tone(CellTone::Muted),
        _ => DisplayCell::missing(),
    }
}

fn historical_order_cell(
    snapshot: &DetailSnapshot,
    row: usize,
    col: usize,
    time_zone: UtcOffset,
    lang: &LanguageState,
) -> DisplayCell {
    let DetailData::HistoricalOrders(orders) = &snapshot.data else {
        return DisplayCell::missing();
    };
    let Some(order) = orders.get(row) else {
        return DisplayCell::missing();
    };
    let precision = &snapshot.precision;
    match col {
        0 => DisplayCell::text(precision.listing_label(&order.listing)),
        1 => side_cell(order.side, lang),
        2 => market_qty_cell(precision, &order.listing, order.quantity),
        3 => money_amount_cell(precision, order.quantity.checked_mul(order.price)),
        4 => market_price_cell(precision, &order.listing, order.price, lang),
        5 => trigger_price(&order.kind).map_or_else(DisplayCell::missing, |price| {
            market_price_cell(precision, &order.listing, price, lang)
        }),
        6 => bool_cell(order.reduce_only, lang),
        7 => DisplayCell::text(order.status.clone()),
        8 => DisplayCell::numeric(format_absolute_time(order.timestamp.as_i64(), time_zone))
            .tone(CellTone::Muted),
        _ => DisplayCell::missing(),
    }
}

fn ledger_cell(
    snapshot: &DetailSnapshot,
    row: usize,
    col: usize,
    time_zone: UtcOffset,
    lang: &LanguageState,
) -> DisplayCell {
    let DetailData::Ledger(events) = &snapshot.data else {
        return DisplayCell::missing();
    };
    let Some(event) = events.get(row) else {
        return DisplayCell::missing();
    };
    let precision = &snapshot.precision;
    match col {
        0 => event
            .asset
            .as_deref()
            .map_or_else(DisplayCell::missing, |asset| {
                DisplayCell::text(precision.asset_label(asset, lang))
            }),
        1 => DisplayCell::text(event.kind.clone()),
        2 => money_amount_cell(precision, event.amount),
        3 => money_amount_cell(precision, event.value),
        4 => DisplayCell::numeric(format_absolute_time(event.timestamp.as_i64(), time_zone))
            .tone(CellTone::Muted),
        _ => DisplayCell::missing(),
    }
}

fn signed_tone(value: Decimal) -> CellTone {
    match value.cmp(&Decimal::ZERO) {
        std::cmp::Ordering::Less => CellTone::Negative,
        std::cmp::Ordering::Equal => CellTone::Muted,
        std::cmp::Ordering::Greater => CellTone::Positive,
    }
}

fn side_cell(side: TradeSide, lang: &LanguageState) -> DisplayCell {
    match side {
        TradeSide::Buy => {
            DisplayCell::text(lang.text("widget.hyperliquid_wallet.buy")).tone(CellTone::Positive)
        }
        TradeSide::Sell => {
            DisplayCell::text(lang.text("widget.hyperliquid_wallet.sell")).tone(CellTone::Negative)
        }
    }
}

fn bool_cell(value: bool, lang: &LanguageState) -> DisplayCell {
    DisplayCell::text(if value {
        lang.text("common.yes")
    } else {
        lang.text("common.no")
    })
}

fn money_amount_cell(precision: &DisplayPrecision, value: Option<Decimal>) -> DisplayCell {
    value.map_or_else(DisplayCell::missing, |amount| {
        DisplayCell::numeric(precision.format_money(amount))
    })
}

fn market_qty_cell(
    precision: &DisplayPrecision,
    listing: &ListingKey,
    quantity: Decimal,
) -> DisplayCell {
    let Ok(formatted) = precision.format_listing_quantity(listing, quantity) else {
        return DisplayCell::missing();
    };
    let mut cell = DisplayCell::numeric(formatted);
    if let Some(unit) = precision.listing_quantity_unit_label(listing) {
        cell = cell.unit(unit);
    }
    cell
}

fn market_price_cell(
    precision: &DisplayPrecision,
    listing: &ListingKey,
    price: Decimal,
    lang: &LanguageState,
) -> DisplayCell {
    let Ok(formatted) = precision.format_listing_price(listing, price) else {
        return DisplayCell::missing();
    };
    DisplayCell::numeric(formatted).unit(precision.listing_quote_label(listing, lang))
}

fn optional_price_cell(
    precision: &DisplayPrecision,
    listing: &ListingKey,
    price: Option<Decimal>,
    lang: &LanguageState,
) -> DisplayCell {
    price.map_or_else(DisplayCell::missing, |p| {
        market_price_cell(precision, listing, p, lang)
    })
}

fn balance_price_cell(
    precision: &DisplayPrecision,
    row: &SpotBalanceRow,
    price: Decimal,
    lang: &LanguageState,
) -> DisplayCell {
    match row.price_listing.as_ref() {
        Some(listing) => market_price_cell(precision, listing, price, lang),
        None => precision
            .format_asset_price(row.asset.as_str(), price)
            .map_or_else(
                |_| DisplayCell::missing(),
                |formatted| {
                    DisplayCell::numeric(formatted)
                        .unit(precision.asset_label(row.asset.as_str(), lang))
                },
            ),
    }
}

fn asset_qty_cell(
    precision: &DisplayPrecision,
    asset: &str,
    value: Decimal,
    lang: &LanguageState,
) -> DisplayCell {
    precision.format_asset_quantity(asset, value).map_or_else(
        |_| DisplayCell::missing(),
        |formatted| DisplayCell::numeric(formatted).unit(precision.asset_label(asset, lang)),
    )
}

fn trigger_price(kind: &HyperliquidOrderKind) -> Option<Decimal> {
    match kind {
        HyperliquidOrderKind::StopMarket { trigger_price }
        | HyperliquidOrderKind::StopLimit { trigger_price }
        | HyperliquidOrderKind::TakeProfitMarket { trigger_price }
        | HyperliquidOrderKind::TakeProfitLimit { trigger_price } => Some(*trigger_price),
        HyperliquidOrderKind::Market | HyperliquidOrderKind::Limit => None,
    }
}
