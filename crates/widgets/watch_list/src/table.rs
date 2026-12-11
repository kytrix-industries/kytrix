use std::{cell::RefCell, rc::Rc};

use ahash::AHashMap;
use market_model::{InstrumentSelection, ListingKey};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    color::Color,
    math::{LogicalEdges, LogicalPx, px},
    platform::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    tree::NodeId,
};
use ui_kit::{
    controls::{
        button::{ButtonTone, IconButton},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone},
    },
    finance::{
        data_grid::{
            DataGrid, DataGridModel, DataGridRowKind, GridColumn, GridScrollCallback,
            RowClickCallback,
        },
        numeric::NumericText,
    },
    kit::{context::UiContext, icon::IconName, surface::Separator},
    theme::{ControlSize, TerminalPalette, TextRole, blend_over},
};
use widget::services::LanguageState;

use crate::model::{
    EntryState, MarketTableKind, PriceDirection, format_ticker_metrics, unloaded_route_notice,
};

#[derive(Clone, Debug)]
pub enum UiAction {
    OpenPicker,
    AddPicked(InstrumentSelection),
    DismissBanner,
    SelectRow(ListingKey),
    RetryEntry(ListingKey),
    RemoveEntry(ListingKey),
    ScrollTable { kind: MarketTableKind, delta_y: f32 },
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

#[derive(Clone, Debug, Default)]
pub struct TableScrollOffsets {
    pub continuous_y: f32,
    pub us_session_y: f32,
}

impl TableScrollOffsets {
    pub fn get(&self, kind: MarketTableKind) -> f32 {
        match kind {
            MarketTableKind::Continuous => self.continuous_y,
            MarketTableKind::UsSession => self.us_session_y,
        }
    }

    pub fn set(&mut self, kind: MarketTableKind, value: f32) {
        match kind {
            MarketTableKind::Continuous => self.continuous_y = value,
            MarketTableKind::UsSession => self.us_session_y = value,
        }
    }
}

pub fn build_columns(kind: MarketTableKind, lang: &LanguageState) -> Vec<GridColumn> {
    let (change_key, change_pct_key, volume_key, notional_key) = match kind {
        MarketTableKind::Continuous => (
            "widget.watch_list.change_24h",
            "widget.watch_list.change_percent_24h",
            "widget.watch_list.traded_quantity_24h",
            "widget.watch_list.traded_notional_24h",
        ),
        MarketTableKind::UsSession => (
            "widget.watch_list.us.change",
            "widget.watch_list.us.change_percent",
            "widget.watch_list.us.traded_quantity",
            "widget.watch_list.us.traded_notional",
        ),
    };
    vec![
        GridColumn::new("route", lang.text("common.route"), 1.1),
        GridColumn::new("instrument", lang.text("common.instrument"), 2.2),
        GridColumn::new("price", lang.text("common.price"), 1.2).numeric(),
        GridColumn::new("change", lang.text(change_key), 1.2).numeric(),
        GridColumn::new("change_percent", lang.text(change_pct_key), 0.9).numeric(),
        GridColumn::new("volume", lang.text(volume_key), 1.3).numeric(),
        GridColumn::new("notional", lang.text(notional_key), 1.3).numeric(),
        GridColumn::new("actions", SmolStr::new_static(""), 0.0)
            .fixed(px(56.0))
            .right(),
    ]
}

pub struct BodyRenderContext<'a> {
    pub entries: &'a [EntryState],
    pub highlighted: Option<&'a ListingKey>,
    pub feedback_banner: Option<&'a SmolStr>,
    pub scroll: &'a mut TableScrollOffsets,
    pub pending_flashes: &'a AHashMap<ListingKey, PriceDirection>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn clear_children_and_layout_cache(ctx: &mut UiContext<'_>, parent: NodeId) {
    let children: Vec<NodeId> = ctx.window.tree.children(parent).collect();
    for child in children {
        clear_subtree_layout_cache(ctx, child);
        ctx.window.remove_node(child);
    }
    invalidate_ancestors_layout(ctx, parent);
}

pub fn clear_subtree_layout_cache(ctx: &mut UiContext<'_>, root: NodeId) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let mut child = ctx.window.tree.first_child(node);
        while let Some(next) = child {
            stack.push(next);
            child = ctx.window.tree.next_sibling(next);
        }
    }
    invalidate_ancestors_layout(ctx, root);
}

fn invalidate_ancestors_layout(ctx: &mut UiContext<'_>, start: NodeId) {
    let mut cursor = Some(start);
    while let Some(node) = cursor {
        cursor = ctx.window.tree.parent(node);
    }
    let root = ctx.window.tree.root();
    ctx.window
        .tree
        .mark_dirty(root, ui_core::tree::DirtyFlags::LAYOUT);
}

pub fn render_body(ctx: &mut UiContext<'_>, body_slot: NodeId, state: &mut BodyRenderContext<'_>) {
    clear_children_and_layout_cache(ctx, body_slot);

    let surface_bg = blend_over(ctx.theme.palette.glass_panel, ctx.theme.palette.canvas);
    let container = ctx.mount_box(
        body_slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_background(surface_bg),
    );

    if let Some(message) = state.feedback_banner {
        let banner_wrap = ctx.mount_box(
            container,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(6.0), px(4.0))),
            VisualStyle::default(),
        );
        let banner = AlertBanner::new(message.clone(), AlertTone::Warning)
            .mount(ctx, banner_wrap)
            .root();
        let actions = Rc::clone(state.actions);
        let dispatcher = state.dispatcher.clone();
        IconButton::new(IconName::Close, state.lang.text("common.close"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, banner, move || {
                actions.borrow_mut().push(UiAction::DismissBanner);
                dispatcher.wake();
            });
    }

    let mut continuous_indices: Vec<usize> = Vec::with_capacity(state.entries.len());
    let mut session_indices: Vec<usize> = Vec::new();
    for (idx, entry) in state.entries.iter().enumerate() {
        match entry.table_kind() {
            MarketTableKind::Continuous => continuous_indices.push(idx),
            MarketTableKind::UsSession => session_indices.push(idx),
        }
    }

    let show_continuous = !continuous_indices.is_empty() || session_indices.is_empty();
    let show_session = !session_indices.is_empty();

    let total_body_h = ctx
        .window
        .tree
        .geometry(body_slot)
        .map(|g| g.world_rect.size.height.value())
        .filter(|h| *h > 40.0)
        .unwrap_or(600.0);
    let table_count = usize::from(show_continuous) + usize::from(show_session);
    let base_viewport_h = if table_count > 1 {
        ((total_body_h - 32.0) * 0.5).max(160.0)
    } else {
        (total_body_h - 24.0).max(240.0)
    };

    if show_continuous {
        let section_weight = if show_session {
            (continuous_indices.len().max(1) as f32).clamp(1.0, 5.0)
        } else {
            1.0
        };
        let section = ctx.mount_box(
            container,
            LayoutStyle::default()
                .column()
                .flex_grow(section_weight)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        mount_market_table(
            ctx,
            section,
            MarketTableKind::Continuous,
            &continuous_indices,
            px(base_viewport_h),
            state,
        );
    }

    if show_continuous && show_session {
        Separator::horizontal().mount(ctx, container);
    }

    if show_session {
        let section_weight = if show_continuous {
            (session_indices.len().max(1) as f32).clamp(1.0, 5.0)
        } else {
            1.0
        };
        let section = ctx.mount_box(
            container,
            LayoutStyle::default()
                .column()
                .flex_grow(section_weight)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        mount_market_table(
            ctx,
            section,
            MarketTableKind::UsSession,
            &session_indices,
            px(base_viewport_h),
            state,
        );
    }

    clear_subtree_layout_cache(ctx, body_slot);
}

fn mount_market_table(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    kind: MarketTableKind,
    indices: &[usize],
    viewport_height: LogicalPx,
    state: &mut BodyRenderContext<'_>,
) {
    let columns = build_columns(kind, state.lang);
    let row_height = ctx.theme.density.row_height;
    let empty_placeholder = indices.is_empty();
    let row_count = if empty_placeholder { 1 } else { indices.len() };

    let mut model = DataGridModel::uniform(row_count, row_height, viewport_height);
    let clamped_scroll = px(state.scroll.get(kind));
    model.scroll_to(clamped_scroll);
    state.scroll.set(kind, model.scroll_y.value());

    if !empty_placeholder && let Some(highlighted) = state.highlighted {
        model.selected_row = indices
            .iter()
            .position(|&entry_idx| &state.entries[entry_idx].key == highlighted);
    }

    let row_keys: Vec<ListingKey> = indices
        .iter()
        .map(|&entry_idx| state.entries[entry_idx].key.clone())
        .collect();
    let on_row_click: Option<RowClickCallback> = if empty_placeholder {
        None
    } else {
        let actions = Rc::clone(state.actions);
        let dispatcher = state.dispatcher.clone();
        Some(Rc::new(RefCell::new(move |row_idx: usize| {
            if let Some(key) = row_keys.get(row_idx) {
                actions.borrow_mut().push(UiAction::SelectRow(key.clone()));
                dispatcher.wake();
            }
        })))
    };

    let on_scroll: Option<GridScrollCallback> = {
        let actions = Rc::clone(state.actions);
        let dispatcher = state.dispatcher.clone();
        Some(Rc::new(RefCell::new(move |delta_y: f32| {
            actions
                .borrow_mut()
                .push(UiAction::ScrollTable { kind, delta_y });
            dispatcher.wake();
        })))
    };

    let cell_env = CellRenderEnv {
        actions: state.actions,
        dispatcher: state.dispatcher,
        lang: state.lang,
    };
    let lang = state.lang;
    let entries = state.entries;
    let pending_flashes = state.pending_flashes;
    let empty_notice = lang.text("common.no_data");

    let grid = DataGrid::new(columns)
        .on_row_click(on_row_click)
        .on_scroll(on_scroll);
    let _ = grid.mount_virtual_with(
        ctx,
        parent,
        &model,
        |row_idx| {
            if empty_placeholder {
                return DataGridRowKind::SpanNotice(empty_notice.clone());
            }
            let entry = &entries[indices[row_idx]];
            if !entry.route_loaded {
                DataGridRowKind::SpanNotice(unloaded_route_notice(&entry.key.route, lang))
            } else {
                DataGridRowKind::Cells
            }
        },
        |ctx, cell, row_idx, col_idx, _col| {
            if empty_placeholder {
                return;
            }
            let entry = &entries[indices[row_idx]];
            render_cell(
                ctx,
                cell,
                entry,
                col_idx,
                pending_flashes.get(&entry.key).copied(),
                &cell_env,
            );
        },
    );
}

struct CellRenderEnv<'a> {
    actions: &'a UiActionQueue,
    dispatcher: &'a Dispatcher,
    lang: &'a LanguageState,
}

fn render_cell(
    ctx: &mut UiContext<'_>,
    cell: NodeId,
    entry: &EntryState,
    col_idx: usize,
    tick_flash: Option<PriceDirection>,
    env: &CellRenderEnv<'_>,
) {
    let actions = env.actions;
    let dispatcher = env.dispatcher;
    let lang = env.lang;
    let palette = ctx.theme.palette;
    match col_idx {
        0 => {
            mount_single_line_text(
                ctx,
                cell,
                entry.route_label.clone(),
                TextRole::Meta,
                palette.text_secondary,
                TextAlign::Start,
            );
        }
        1 => {
            let inner = ctx.mount_box(
                cell,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .min_width(px(0.0))
                    .align_center()
                    .gap(px(6.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            mount_single_line_text(
                ctx,
                inner,
                entry.instrument_label.clone(),
                TextRole::Label,
                palette.text_primary,
                TextAlign::Start,
            );
            if entry.error.is_some() {
                Badge::new(lang.text("widget.watch_list.ticker_unavailable"))
                    .tone(BadgeTone::Danger)
                    .mount(ctx, inner);
            } else if entry.last_ticker.is_none() {
                Badge::new(lang.text("widget.watch_list.loading_snapshot"))
                    .tone(BadgeTone::Info)
                    .mount(ctx, inner);
            }
        }
        2..=6 => {
            let Some(ticker) = &entry.last_ticker else {
                mount_cell_numeric(
                    ctx,
                    cell,
                    SmolStr::new_static("--"),
                    None,
                    palette.text_muted,
                );
                return;
            };
            let metrics = format_ticker_metrics(
                ticker,
                entry.price_tick,
                &entry.quote_code,
                &entry.quantity_unit_label,
            );
            let price_color = direction_color(metrics.direction, palette.text_primary, palette);
            let delta_color = direction_color(metrics.direction, palette.text_secondary, palette);
            match col_idx {
                2 => {
                    mount_cell_numeric(ctx, cell, metrics.price, metrics.price_unit, price_color);
                    if let Some(flash_dir) = tick_flash
                        && !matches!(flash_dir, PriceDirection::Flat)
                    {
                        ctx.trigger_tick_flash(cell, matches!(flash_dir, PriceDirection::Up));
                    }
                }
                3 => {
                    mount_cell_numeric(ctx, cell, metrics.change, metrics.change_unit, delta_color);
                }
                4 => {
                    mount_cell_numeric(ctx, cell, metrics.change_percent, None, delta_color);
                }
                5 => {
                    let color = if metrics.volume == "--" {
                        palette.text_muted
                    } else {
                        palette.text_primary
                    };
                    mount_cell_numeric(ctx, cell, metrics.volume, metrics.volume_unit, color);
                }
                6 => {
                    let color = if metrics.notional == "--" {
                        palette.text_muted
                    } else {
                        palette.text_primary
                    };
                    mount_cell_numeric(ctx, cell, metrics.notional, metrics.notional_unit, color);
                }
                _ => {}
            }
        }
        7 => {
            let group = ctx.mount_box(
                cell,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .justify_end()
                    .gap(px(4.0), px(0.0)),
                VisualStyle::default(),
            );
            if entry.error.is_some() {
                let retry_actions = Rc::clone(actions);
                let retry_dispatcher = dispatcher.clone();
                let retry_key = entry.key.clone();
                let retry_label =
                    format_smolstr!("{} {}", lang.text("common.retry"), entry.instrument_label);
                IconButton::new(IconName::Refresh, retry_label)
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .mount_with(ctx, group, move || {
                        retry_actions
                            .borrow_mut()
                            .push(UiAction::RetryEntry(retry_key.clone()));
                        retry_dispatcher.wake();
                    });
            }
            let remove_actions = Rc::clone(actions);
            let remove_dispatcher = dispatcher.clone();
            let remove_key = entry.key.clone();
            let remove_label = format_smolstr!(
                "{} {}",
                lang.text("widget.watch_list.remove"),
                entry.instrument_label
            );
            IconButton::new(IconName::Close, remove_label)
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(ctx, group, move || {
                    remove_actions
                        .borrow_mut()
                        .push(UiAction::RemoveEntry(remove_key.clone()));
                    remove_dispatcher.wake();
                });
        }
        _ => {}
    }
}

fn direction_color(
    direction: PriceDirection,
    flat_color: Color,
    palette: TerminalPalette,
) -> Color {
    match direction {
        PriceDirection::Up => palette.market_up,
        PriceDirection::Down => palette.market_down,
        PriceDirection::Flat => flat_color,
    }
}

fn mount_single_line_text(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    text: SmolStr,
    role: TextRole,
    color: Color,
    align: TextAlign,
) -> NodeId {
    let mut style = ctx.theme.text_style(role, color);
    style.align = align;
    style.wrap = TextWrap::NoWrap;
    style.overflow = TextOverflow::Ellipsis;
    style.max_lines = Some(1);
    ctx.mount_text_styled(
        parent,
        text,
        style,
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    )
}

fn mount_cell_numeric(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    value: SmolStr,
    unit: Option<SmolStr>,
    color: Color,
) -> NodeId {
    let mut numeric = NumericText::raw(value).color(color).align(TextAlign::End);
    if let Some(u) = unit {
        numeric = numeric.unit(u);
    }
    let node = numeric.mount(
        ctx,
        parent,
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    );
    if let Some(content) = ctx.window.texts.get_mut(node)
        && let Some(style) = content.style_override.as_mut()
    {
        style.wrap = TextWrap::NoWrap;
        style.overflow = TextOverflow::Ellipsis;
        style.max_lines = Some(1);
    }
    node
}
