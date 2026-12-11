use std::{cell::RefCell, rc::Rc, sync::Arc};

use market_model::PositionSide;
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::{
    color::Color,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalPx, px},
    platform::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    tree::{DirtyFlags, NodeId},
};
use ui_kit::{
    finance::{
        data_grid::{
            DataGrid, DataGridModel, DataGridRowKind, GridColumn, GridScrollCallback,
            RowClickCallback,
        },
        numeric::NumericText,
    },
    kit::context::UiContext,
    theme::{SurfaceRole, TextRole, blend_over},
};
use widget::services::LanguageState;

use crate::{
    format::{
        format_force_order_amount, format_force_order_price, format_force_order_time,
        grid_a11y_label, route_display_label,
    },
    model::{ForceOrderRow, ForceOrderStore},
};

pub const GRID_HEADER_HEIGHT_PX: f32 = 25.0;

#[derive(Clone, Copy, Debug)]
pub enum UiAction {
    ScrollDelta(f32),
    HoverRow(u64),
    LeaveRow(u64),
    ToggleSelectRow(u64),
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

pub struct BodyRenderContext<'a> {
    pub store: &'a ForceOrderStore,
    pub scroll_y: &'a mut f32,
    pub viewport_height: LogicalPx,
    pub selected_row_id: Option<u64>,
    pub hovered_row_id: Option<u64>,
    pub flash_top_side: Option<PositionSide>,
    pub time_zone: UtcOffset,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn build_columns(lang: &LanguageState) -> Vec<GridColumn> {
    vec![
        GridColumn::new("route", lang.text("common.route"), 1.1),
        GridColumn::new("pair", lang.text("common.pair"), 1.9),
        GridColumn::new("price", lang.text("common.price"), 1.2).numeric(),
        GridColumn::new("amount", lang.text("common.amount"), 1.1).numeric(),
        GridColumn::new("time", lang.text("common.time"), 1.1).numeric(),
    ]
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
    ctx.window.tree.mark_dirty(root, DirtyFlags::LAYOUT);
}

pub fn render_body(
    ctx: &mut UiContext<'_>,
    body_slot: NodeId,
    state: &mut BodyRenderContext<'_>,
) -> Vec<(u64, NodeId)> {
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

    let columns = build_columns(state.lang);
    let row_height = ctx.theme.density.row_height;
    let empty_placeholder = state.store.is_empty();
    let row_count = if empty_placeholder {
        1
    } else {
        state.store.len()
    };

    let mut model = DataGridModel::uniform(row_count, row_height, state.viewport_height);
    model.scroll_to(px(*state.scroll_y));
    *state.scroll_y = model.scroll_y.value();

    if !empty_placeholder && let Some(selected_id) = state.selected_row_id {
        model.selected_row = state.store.position_by_id(selected_id);
    }

    let range = model.visible_range();
    let visible_ids: Vec<(usize, u64)> = if empty_placeholder {
        Vec::new()
    } else {
        range
            .clone()
            .filter_map(|row_idx| {
                state
                    .store
                    .get_newest_first(row_idx)
                    .map(|row| (row_idx, row.id))
            })
            .collect()
    };

    let on_row_click: Option<RowClickCallback> = if empty_placeholder {
        None
    } else {
        let actions = Rc::clone(state.actions);
        let dispatcher = state.dispatcher.clone();
        let row_ids = visible_ids.clone();
        Some(Rc::new(RefCell::new(move |row_idx: usize| {
            if let Some((_, id)) = row_ids.iter().find(|(idx, _)| *idx == row_idx) {
                actions.borrow_mut().push(UiAction::ToggleSelectRow(*id));
                dispatcher.wake();
            }
        })))
    };

    let on_scroll: Option<GridScrollCallback> = {
        let actions = Rc::clone(state.actions);
        let dispatcher = state.dispatcher.clone();
        Some(Rc::new(RefCell::new(move |delta_y: f32| {
            actions.borrow_mut().push(UiAction::ScrollDelta(delta_y));
            dispatcher.wake();
        })))
    };

    let store = state.store;
    let lang = state.lang;
    let time_zone = state.time_zone;
    let empty_notice = lang.text("common.no_data");

    let grid = DataGrid::new(columns)
        .on_row_click(on_row_click)
        .on_scroll(on_scroll);
    let (grid_root, mounted_range, mounted_rows) = grid.mount_virtual_with(
        ctx,
        container,
        &model,
        |_| {
            if empty_placeholder {
                DataGridRowKind::SpanNotice(empty_notice.clone())
            } else {
                DataGridRowKind::Cells
            }
        },
        |ui, cell, row_idx, col_idx, _| {
            if empty_placeholder {
                return;
            }
            let Some(row) = store.get_newest_first(row_idx) else {
                return;
            };
            render_cell(ui, cell, row, col_idx, time_zone, lang);
        },
    );

    ctx.set_a11y(
        grid_root,
        accesskit::Role::Grid,
        grid_a11y_label(lang),
        None,
    );

    let mut row_bindings = Vec::with_capacity(mounted_rows.len());
    if !empty_placeholder {
        for (offset, &row_node) in mounted_rows.iter().enumerate() {
            let row_idx = mounted_range.start + offset;
            let Some(row) = store.get_newest_first(row_idx) else {
                continue;
            };
            let row_id = row.id;
            let actions = Rc::clone(state.actions);
            let dispatcher = state.dispatcher.clone();
            ctx.window
                .interaction
                .on_event(row_node, EventPhase::Target, move |ev, _| match ev.event {
                    RoutedEvent::PointerEnter { .. } => {
                        actions.borrow_mut().push(UiAction::HoverRow(row_id));
                        dispatcher.wake();
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        actions.borrow_mut().push(UiAction::LeaveRow(row_id));
                        dispatcher.wake();
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                });
            row_bindings.push((row_id, row_node));
        }

        apply_row_visual_states(
            ctx,
            &row_bindings,
            state.selected_row_id,
            state.hovered_row_id,
        );

        if let Some(side) = state.flash_top_side
            && mounted_range.start == 0
            && !ctx.theme.config.reduce_motion
            && let Some(&top_row) = mounted_rows.first()
        {
            ctx.trigger_tick_flash(top_row, matches!(side, PositionSide::Long));
        }
    }

    clear_subtree_layout_cache(ctx, body_slot);
    row_bindings
}

pub fn apply_row_visual_states(
    ctx: &mut UiContext<'_>,
    mounted_rows: &[(u64, NodeId)],
    selected_row_id: Option<u64>,
    hovered_row_id: Option<u64>,
) {
    for &(row_id, node) in mounted_rows {
        if !ctx.window.tree.is_alive(node) {
            continue;
        }
        let mut visual = ctx.theme.surface_visual(SurfaceRole::FlatRow);
        if selected_row_id == Some(row_id) {
            visual = visual
                .with_background(ctx.theme.palette.accent_soft)
                .with_border(px(1.0), ctx.theme.palette.accent_border)
                .with_radius(ctx.theme.radius.control);
        } else if hovered_row_id == Some(row_id) {
            visual = visual
                .with_background(ctx.theme.palette.hover_veil)
                .with_radius(ctx.theme.radius.control);
        }
        let _ = ctx.window.tree.set_visual_style(node, Arc::new(visual));
    }
    ctx.window.mark_scene_dirty();
}

fn render_cell(
    ctx: &mut UiContext<'_>,
    cell: NodeId,
    row: &ForceOrderRow,
    col_idx: usize,
    time_zone: UtcOffset,
    lang: &LanguageState,
) {
    let palette = ctx.theme.palette;
    match col_idx {
        0 => {
            mount_single_line_text(
                ctx,
                cell,
                route_display_label(&row.order.listing.route, lang),
                TextRole::Meta,
                palette.text_secondary,
                TextAlign::Start,
            );
        }
        1 => {
            let pair_label = row
                .meta
                .label
                .clone()
                .unwrap_or_else(|| lang.text("error.display.unknown_listing"));
            let pair_color = ctx
                .theme
                .market_color(matches!(row.order.position_side, PositionSide::Long));
            mount_single_line_text(
                ctx,
                cell,
                pair_label,
                TextRole::Label,
                pair_color,
                TextAlign::Start,
            );
        }
        2 => {
            mount_cell_numeric(
                ctx,
                cell,
                format_force_order_price(&row.order, row.meta.precision),
                palette.text_primary,
            );
        }
        3 => {
            mount_cell_numeric(
                ctx,
                cell,
                format_force_order_amount(&row.order, row.meta.precision),
                palette.text_primary,
            );
        }
        _ => {
            mount_cell_numeric(
                ctx,
                cell,
                format_force_order_time(row.order.timestamp, time_zone),
                palette.text_secondary,
            );
        }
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

fn mount_cell_numeric(ctx: &mut UiContext<'_>, parent: NodeId, value: SmolStr, color: Color) {
    let node = NumericText::raw(value)
        .color(color)
        .align(TextAlign::End)
        .mount(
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
}
