use std::{cell::RefCell, rc::Rc, sync::Arc};

use market_participants_connector::account::shared::{OrderKind, PositionDirection};
use market_participants_model::{
    asset::AssetId,
    decimal::{Price, ProfitOrLoss, Quantity, SignedQuantity},
    identifier::WalletAddress,
    listing::route::VenueListingKey,
    market::{
        account::AssetAmount,
        price::MarketPrice,
        units::{MarketQuantity, Side},
    },
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::{
    math::{LogicalEdges, px},
    platform::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::{TextAlign, TextOverflow, TextWrap},
    tree::NodeId,
};
use ui_kit::{finance::data_grid::GridScrollCallback, prelude::*};
use widget::services::LanguageState;

use crate::model::{
    DetailData, DetailSnapshot, DetailTab, DisplayPrecision, SpotBalanceRow, WalletError,
    format_absolute_time,
};

#[derive(Clone, Debug)]
pub enum DetailUiAction {
    Back,
    CopyAddress(WalletAddress),
    Refresh,
    SelectTab(DetailTab),
    Retry,
    Scroll(f32),
}

pub type DetailActionQueue = Rc<RefCell<Vec<DetailUiAction>>>;

pub struct DetailRenderState<'a> {
    pub address: &'a WalletAddress,
    pub tab: DetailTab,
    pub snapshot: Option<&'a Arc<DetailSnapshot>>,
    pub loading: bool,
    pub error: Option<&'a WalletError>,
    pub scroll_y: &'a mut f32,
    pub body_width: f32,
    pub body_height: f32,
    pub time_zone: UtcOffset,
    pub lang: &'a LanguageState,
    pub actions: &'a DetailActionQueue,
    pub dispatcher: &'a Dispatcher,
}

pub fn render_detail_page(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    state: &mut DetailRenderState<'_>,
) {
    let palette = ctx.theme.palette;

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
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Sm)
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
        SmolStr::new(state.address.as_str()),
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

    let copy_addr = state.address.clone();
    let copy_actions = Rc::clone(state.actions);
    let copy_wake = state.dispatcher.clone();
    IconButton::new(
        IconName::Copy,
        state.lang.text("window.account.copy_wallet_address"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Sm)
    .mount_with(ctx, right_group, move || {
        copy_actions
            .borrow_mut()
            .push(DetailUiAction::CopyAddress(copy_addr.clone()));
        copy_wake.wake();
    });

    let refresh_actions = Rc::clone(state.actions);
    let refresh_wake = state.dispatcher.clone();
    IconButton::new(
        IconName::Refresh,
        state.lang.text("widget.hyperliquid_wallet.refresh"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Sm)
    .mount_with(ctx, right_group, move || {
        refresh_actions.borrow_mut().push(DetailUiAction::Refresh);
        refresh_wake.wake();
    });

    Separator::horizontal().mount(ctx, parent);

    let compact_tabs = state.body_width < 760.0;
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
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(px(8.0), px(4.0)))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    let tab_actions = Rc::clone(state.actions);
    let tab_wake = state.dispatcher.clone();
    TabBar::new(tab_items, state.tab.index())
        .style(TabStyle::Underline)
        .mount_with(ctx, tab_wrap, move |idx| {
            if let Some(tab) = DetailTab::from_index(idx) {
                tab_actions
                    .borrow_mut()
                    .push(DetailUiAction::SelectTab(tab));
                tab_wake.wake();
            }
        });

    Separator::horizontal().mount(ctx, parent);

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

    if let Some(error) = state.error {
        if state.snapshot.is_none() {
            let err_wrap = ctx.mount_box(
                content,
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
                .tone(ButtonTone::Glass)
                .size(ControlSize::Sm)
                .mount_with(ctx, err_wrap, move || {
                    retry_actions.borrow_mut().push(DetailUiAction::Retry);
                    retry_wake.wake();
                });
            return;
        }
        let banner_wrap = ctx.mount_box(
            content,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(4.0))),
            VisualStyle::default(),
        );
        let banner =
            AlertBanner::new(error.localize(state.lang), AlertTone::Danger).mount(ctx, banner_wrap);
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

    let Some(snapshot) = state.snapshot else {
        if state.loading {
            let loading_wrap = ctx.mount_box(
                content,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), px(8.0)),
                VisualStyle::default(),
            );
            Spinner::new(px(18.0)).mount(ctx, loading_wrap);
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
    let columns = build_columns(state.tab, narrow_table, state.lang);
    let data_rows = row_count(state.tab, snapshot);
    let is_empty = data_rows == 0;
    let grid_rows = if is_empty { 1 } else { data_rows };
    let row_height = ctx.theme.density.row_height;
    let viewport_h = (state.body_height - 108.0).max(160.0);

    let mut model = DataGridModel::uniform(grid_rows, row_height, px(viewport_h));
    model.scroll_to(px(*state.scroll_y));
    *state.scroll_y = model.scroll_y.value();

    let scroll_cb: Option<GridScrollCallback> = {
        let actions = Rc::clone(state.actions);
        let wake = state.dispatcher.clone();
        Some(Rc::new(RefCell::new(move |delta_y: f32| {
            actions.borrow_mut().push(DetailUiAction::Scroll(delta_y));
            wake.wake();
        })))
    };

    let empty_notice = state.lang.text("common.no_data");
    let tab = state.tab;
    let time_zone = state.time_zone;
    let lang = state.lang;
    let grid = DataGrid::new(columns);
    let _ = grid.mount_virtual_with(
        ctx,
        content,
        &model,
        None,
        scroll_cb,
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
        if let Some(content) = ctx.window.texts.get_mut(node)
            && let Some(style) = content.style_override.as_mut()
        {
            style.wrap = TextWrap::NoWrap;
            style.overflow = TextOverflow::Ellipsis;
            style.max_lines = Some(1);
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
        0 => DisplayCell::text(precision.asset_label(&entry.asset, lang)),
        1 => entry
            .asset_share
            .clone()
            .map_or_else(DisplayCell::missing, DisplayCell::numeric),
        2 => asset_qty_cell(precision, &entry.asset, entry.total, lang).tone(
            if entry.total.inner() < 0 {
                CellTone::Negative
            } else {
                CellTone::Default
            },
        ),
        3 => entry.value.map_or_else(DisplayCell::missing, |val| {
            DisplayCell::numeric(precision.format_money_signed_quantity(val)).tone(
                if val.inner() < 0 {
                    CellTone::Negative
                } else {
                    CellTone::Default
                },
            )
        }),
        4 => entry
            .price
            .as_ref()
            .map_or_else(DisplayCell::missing, |price| {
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
    let has_pnl = pos.entry_price.is_some() && pos.mark_price.is_some()
        || !pos.unrealized_pnl.value.is_zero();
    match col {
        0 => DisplayCell::text(precision.listing_label(&pos.listing, lang)),
        1 => match pos.direction {
            PositionDirection::Long => {
                DisplayCell::text(lang.text("widget.hyperliquid_wallet.long"))
                    .tone(CellTone::Positive)
            }
            PositionDirection::Short => {
                DisplayCell::text(lang.text("widget.hyperliquid_wallet.short"))
                    .tone(CellTone::Negative)
            }
        },
        2 => money_amount_cell(precision, pos.position_value.as_ref()),
        3 => {
            if has_pnl {
                let pnl = pos.unrealized_pnl.value;
                DisplayCell::numeric(precision.format_money_profit(pnl)).tone(signed_tone(pnl))
            } else {
                DisplayCell::missing()
            }
        }
        4 => optional_price_cell(precision, &pos.listing, pos.entry_price.as_ref(), lang),
        5 => optional_price_cell(precision, &pos.listing, pos.mark_price.as_ref(), lang),
        6 => optional_price_cell(
            precision,
            &pos.listing,
            pos.liquidation_price.as_ref(),
            lang,
        ),
        7 => money_amount_cell(precision, pos.margin.as_ref()),
        8 => {
            let funding = pos.funding_since_open.value;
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
        0 => DisplayCell::text(precision.listing_label(&order.listing, lang)),
        1 => DisplayCell::text(precision.listing_collateral_label(&order.listing, lang)),
        2 => side_cell(order.side, lang),
        3 => market_qty_cell(precision, &order.listing, &order.quantity, lang),
        4 => money_amount_cell(
            precision,
            order_notional(order.quantity.value, &order.price).as_ref(),
        ),
        5 => market_price_cell(precision, &order.listing, &order.price, lang),
        6 => trigger_price(&order.kind).map_or_else(DisplayCell::missing, |price| {
            market_price_cell(
                precision,
                &order.listing,
                &MarketPrice {
                    value: price,
                    quote_asset: order.price.quote_asset.clone(),
                    basis: order.price.basis.clone(),
                },
                lang,
            )
        }),
        7 => bool_cell(order.reduce_only, lang),
        8 => DisplayCell::numeric(format_absolute_time(order.timestamp, time_zone))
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
        0 => DisplayCell::text(precision.listing_label(&fill.listing, lang)),
        1 => side_cell(fill.side, lang),
        2 => market_qty_cell(precision, &fill.listing, &fill.quantity, lang),
        3 => precision
            .format_listing_signed_quantity(&fill.listing, fill.start_position)
            .map_or_else(
                |_| DisplayCell::missing(),
                |formatted| {
                    DisplayCell::numeric(formatted).tone(if fill.start_position.inner() < 0 {
                        CellTone::Negative
                    } else {
                        CellTone::Positive
                    })
                },
            ),
        4 => market_price_cell(precision, &fill.listing, &fill.price, lang),
        5 => {
            let pnl = fill.closed_pnl.value;
            DisplayCell::numeric(precision.format_money_profit(pnl)).tone(signed_tone(pnl))
        }
        6 => {
            let fee = fill.fee.value;
            DisplayCell::numeric(precision.format_money_profit(fee))
                .unit(precision.asset_label(&fill.fee.asset, lang))
                .tone(signed_tone(fee))
        }
        7 => DisplayCell::numeric(format_absolute_time(fill.timestamp, time_zone))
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
        0 => DisplayCell::text(precision.listing_label(&order.listing, lang)),
        1 => side_cell(order.side, lang),
        2 => market_qty_cell(precision, &order.listing, &order.quantity, lang),
        3 => money_amount_cell(
            precision,
            order_notional(order.quantity.value, &order.price).as_ref(),
        ),
        4 => market_price_cell(precision, &order.listing, &order.price, lang),
        5 => trigger_price(&order.kind).map_or_else(DisplayCell::missing, |price| {
            market_price_cell(
                precision,
                &order.listing,
                &MarketPrice {
                    value: price,
                    quote_asset: order.price.quote_asset.clone(),
                    basis: order.price.basis.clone(),
                },
                lang,
            )
        }),
        6 => bool_cell(order.reduce_only, lang),
        7 => DisplayCell::text(order.status.clone()),
        8 => DisplayCell::numeric(format_absolute_time(order.timestamp, time_zone))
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
            .as_ref()
            .map_or_else(DisplayCell::missing, |asset| {
                DisplayCell::text(precision.asset_label(asset, lang))
            }),
        1 => DisplayCell::text(event.kind.clone()),
        2 => money_amount_cell(precision, event.amount.as_ref()),
        3 => money_amount_cell(precision, event.value.as_ref()),
        4 => DisplayCell::numeric(format_absolute_time(event.timestamp, time_zone))
            .tone(CellTone::Muted),
        _ => DisplayCell::missing(),
    }
}

fn signed_tone(value: SignedQuantity) -> CellTone {
    match ProfitOrLoss::from_inner(value.inner()).inner().cmp(&0) {
        std::cmp::Ordering::Less => CellTone::Negative,
        std::cmp::Ordering::Equal => CellTone::Muted,
        std::cmp::Ordering::Greater => CellTone::Positive,
    }
}

fn side_cell(side: Side, lang: &LanguageState) -> DisplayCell {
    match side {
        Side::Buy => {
            DisplayCell::text(lang.text("widget.hyperliquid_wallet.buy")).tone(CellTone::Positive)
        }
        Side::Sell => {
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

fn money_amount_cell(precision: &DisplayPrecision, value: Option<&AssetAmount>) -> DisplayCell {
    value.map_or_else(DisplayCell::missing, |amount| {
        DisplayCell::numeric(precision.format_money_signed_quantity(amount.value))
    })
}

fn market_qty_cell(
    precision: &DisplayPrecision,
    listing: &VenueListingKey,
    quantity: &MarketQuantity,
    lang: &LanguageState,
) -> DisplayCell {
    let Ok(formatted) = precision.format_listing_quantity(listing, quantity.value) else {
        return DisplayCell::missing();
    };
    let mut cell = DisplayCell::numeric(formatted);
    if let Some(unit) = precision.quantity_unit_label(&quantity.unit, lang)
        && !quantity.unit.is_notional()
    {
        cell = cell.unit(unit);
    }
    cell
}

fn market_price_cell(
    precision: &DisplayPrecision,
    listing: &VenueListingKey,
    price: &MarketPrice,
    lang: &LanguageState,
) -> DisplayCell {
    let Ok(formatted) = precision.format_listing_price(listing, price.value) else {
        return DisplayCell::missing();
    };
    DisplayCell::numeric(formatted).unit(precision.asset_label(&price.quote_asset, lang))
}

fn optional_price_cell(
    precision: &DisplayPrecision,
    listing: &VenueListingKey,
    price: Option<&MarketPrice>,
    lang: &LanguageState,
) -> DisplayCell {
    price.map_or_else(DisplayCell::missing, |p| {
        market_price_cell(precision, listing, p, lang)
    })
}

fn balance_price_cell(
    precision: &DisplayPrecision,
    row: &SpotBalanceRow,
    price: &MarketPrice,
    lang: &LanguageState,
) -> DisplayCell {
    match row.price_listing.as_ref() {
        Some(listing) => market_price_cell(precision, listing, price, lang),
        None => precision
            .format_asset_price(&row.asset, price.value)
            .map_or_else(
                |_| DisplayCell::missing(),
                |formatted| {
                    DisplayCell::numeric(formatted).unit(precision.asset_label(&row.asset, lang))
                },
            ),
    }
}

fn asset_qty_cell(
    precision: &DisplayPrecision,
    asset: &AssetId,
    value: SignedQuantity,
    lang: &LanguageState,
) -> DisplayCell {
    precision.format_asset_quantity(asset, value).map_or_else(
        |_| DisplayCell::missing(),
        |formatted| DisplayCell::numeric(formatted).unit(precision.asset_label(asset, lang)),
    )
}

fn order_notional(quantity: Quantity, price: &MarketPrice) -> Option<AssetAmount> {
    quantity.checked_mul_price(price.value).and_then(|val| {
        i128::try_from(val.inner()).ok().map(|signed| AssetAmount {
            asset: price.quote_asset.clone(),
            value: SignedQuantity::from_inner(signed),
        })
    })
}

fn trigger_price(kind: &OrderKind) -> Option<Price> {
    match kind {
        OrderKind::StopMarket { trigger_price, .. }
        | OrderKind::StopLimit { trigger_price, .. }
        | OrderKind::TakeProfitMarket { trigger_price, .. }
        | OrderKind::TakeProfitLimit { trigger_price, .. } => Some(*trigger_price),
        OrderKind::Market | OrderKind::Limit { .. } => None,
    }
}
