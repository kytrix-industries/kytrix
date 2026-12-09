use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui_core::{
    color::Color,
    interaction::PopupId,
    math::{LogicalEdges, LogicalPx, LogicalRect, px},
    platform::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::{TextOverflow, TextWrap},
    tree::{DirtyFlags, NodeId},
};
use ui_kit::{finance::data_grid::GridScrollCallback, prelude::*};
use widget::services::LanguageState;

use crate::model::{
    CalendarEvent, CalendarRow, CalendarTable, Importance, day_label_text, filter_choice_text,
    format_countdown, format_time, weekday_key,
};

const NARROW_BREAKPOINT_PX: f32 = 560.0;
const WIDE_IMPORTANCE_WIDTH_PX: f32 = 156.0;
const WIDE_DATE_WIDTH_PX: f32 = 184.0;
const WIDE_COUNTRY_WIDTH_PX: f32 = 132.0;
const NARROW_IMPORTANCE_WIDTH_PX: f32 = 114.0;
const NARROW_DATE_WIDTH_PX: f32 = 114.0;
const NARROW_COUNTRY_WIDTH_PX: f32 = 88.0;

const COL_IMPORTANCE_WIDTH_PX: f32 = 74.0;
const COL_TIME_WIDTH_PX: f32 = 54.0;
const COL_COUNTRY_WIDTH_PX: f32 = 58.0;

const DOT_DIAMETER_PX: f32 = 6.0;
const DOT_RADIUS_PX: f32 = 3.0;

const COL_IMPORTANCE: usize = 0;
const COL_TIME: usize = 1;
const COL_COUNTRY: usize = 2;
const COL_NAME: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenFilter {
    Importance,
    Date,
    Country,
}

#[derive(Clone, Copy, Debug)]
pub enum UiAction {
    Refresh,
    ToggleFilter(OpenFilter),
    SelectImportance(usize),
    SelectDate(usize),
    SelectCountry(usize),
    ResetFilters,
    ScrollDelta(f32),
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

#[derive(Clone, Copy, Debug, Default)]
pub struct ToolbarHandles {
    pub countdown_pill: Option<NodeId>,
    pub countdown_text: Option<NodeId>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FilterBarHandles {
    pub importance_trigger: Option<NodeId>,
    pub date_trigger: Option<NodeId>,
    pub country_trigger: Option<NodeId>,
    pub active_popup: Option<(NodeId, PopupId)>,
}

#[derive(Clone, Copy, Debug)]
pub struct BodySlots {
    pub root: NodeId,
    pub filter_slot: NodeId,
    pub divider: NodeId,
    pub grid_slot: NodeId,
}

pub fn importance_color(importance: Importance, theme: &Theme) -> Color {
    let dark = matches!(theme.config.appearance, Appearance::Dark);
    match importance {
        Importance::High => theme.palette.danger,
        Importance::Medium => theme.palette.warning,
        Importance::Low => {
            if dark {
                Color::hex(0x34E0A1)
            } else {
                Color::hex(0x067A54)
            }
        }
        Importance::Unspecified => theme.palette.text_dim,
    }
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
        ctx.window.layout.clear_cache(node);
        let mut child = ctx.window.tree.first_child(node);
        while let Some(next) = child {
            stack.push(next);
            child = ctx.window.tree.next_sibling(next);
        }
    }
    invalidate_ancestors_layout(ctx, root);
}

pub fn close_popup(ctx: &mut UiContext<'_>, active_popup: &mut Option<(NodeId, PopupId)>) {
    if let Some((node, pid)) = active_popup.take() {
        ctx.window.interaction.popups.close(pid);
        clear_subtree_layout_cache(ctx, node);
        ctx.window.remove_node(node);
        ctx.window.mark_scene_dirty();
    }
}

fn invalidate_ancestors_layout(ctx: &mut UiContext<'_>, start: NodeId) {
    let mut cursor = Some(start);
    while let Some(node) = cursor {
        ctx.window.layout.clear_cache(node);
        cursor = ctx.window.tree.parent(node);
    }
    let root = ctx.window.tree.root();
    ctx.window.tree.mark_dirty(root, DirtyFlags::LAYOUT);
}

pub fn mount_body_slots(ctx: &mut UiContext<'_>, body_slot: NodeId) -> BodySlots {
    clear_children_and_layout_cache(ctx, body_slot);
    let surface_bg = blend_over(ctx.theme.palette.glass_panel, ctx.theme.palette.canvas);
    let root = ctx.mount_box(
        body_slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_background(surface_bg),
    );
    let filter_slot = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(px(8.0), px(6.0)))
            .align_center()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    let divider = ctx.mount_box(
        root,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(ctx.theme.palette.divider),
    );
    let grid_slot = ctx.mount_box(
        root,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .width_percent(1.0)
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    clear_subtree_layout_cache(ctx, body_slot);
    BodySlots {
        root,
        filter_slot,
        divider,
        grid_slot,
    }
}

pub fn refresh_body_slot_theme(ctx: &mut UiContext<'_>, slots: BodySlots) {
    let surface_bg = blend_over(ctx.theme.palette.glass_panel, ctx.theme.palette.canvas);
    let _ = ctx.window.tree.set_visual_style(
        slots.root,
        std::sync::Arc::new(VisualStyle::default().with_background(surface_bg)),
    );
    let _ = ctx.window.tree.set_visual_style(
        slots.divider,
        std::sync::Arc::new(VisualStyle::default().with_background(ctx.theme.palette.divider)),
    );
    ctx.window.mark_scene_dirty();
}

pub fn render_toolbar(
    ctx: &mut UiContext<'_>,
    toolbar_slot: NodeId,
    countdown_secs: Option<u64>,
    refresh_disabled: bool,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) -> ToolbarHandles {
    clear_children_and_layout_cache(ctx, toolbar_slot);

    let mut countdown_pill = None;
    let mut countdown_text = None;

    if let Some(secs) = countdown_secs {
        let label = format_countdown(secs);
        let pill = SunkenBox::new()
            .layout(
                LayoutStyle::default()
                    .row()
                    .height(ctx.theme.density.control_height(ControlSize::Xs))
                    .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                    .align_center()
                    .gap(px(4.0), px(0.0))
                    .flex_shrink(0.0),
            )
            .mount(ctx, toolbar_slot);
        ctx.set_a11y(
            pill,
            accesskit::Role::Status,
            SmolStr::new_static("Next refresh"),
            Some(label.clone()),
        );
        Icon::new(IconName::Clock)
            .size(px(11.0))
            .color(ctx.theme.palette.text_muted)
            .mount(ctx, pill);
        let mut style = ctx
            .theme
            .text_style(TextRole::Micro, ctx.theme.palette.text_secondary);
        style.wrap = TextWrap::NoWrap;
        let text_node =
            ctx.mount_text_styled(pill, label, style, LayoutStyle::default().flex_shrink(0.0));
        countdown_pill = Some(pill);
        countdown_text = Some(text_node);
    }

    let action_queue = Rc::clone(actions);
    let wake = dispatcher.clone();
    IconButton::new(
        IconName::Refresh,
        lang.text("widget.financial_calendar.refresh"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .disabled(refresh_disabled)
    .mount_with(ctx, toolbar_slot, move || {
        action_queue.borrow_mut().push(UiAction::Refresh);
        wake.wake();
    });

    clear_subtree_layout_cache(ctx, toolbar_slot);
    ToolbarHandles {
        countdown_pill,
        countdown_text,
    }
}

pub fn update_countdown_in_place(
    ctx: &mut UiContext<'_>,
    handles: ToolbarHandles,
    remaining_secs: u64,
) -> bool {
    let Some(text_node) = handles.countdown_text else {
        return false;
    };
    let label = format_countdown(remaining_secs);
    let changed = ctx
        .window
        .texts
        .get_mut(text_node)
        .is_some_and(|content| content.set_text(label.clone()));
    if changed {
        ctx.window
            .tree
            .mark_dirty(text_node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        invalidate_ancestors_layout(ctx, text_node);
        if let Some(pill) = handles.countdown_pill
            && let Ok(rare) = ctx.window.tree.rare_mut(pill)
        {
            rare.a11y_value = Some(label);
        }
        ctx.window.mark_scene_dirty();
    }
    changed
}

pub fn is_narrow_width(width_px: f32) -> bool {
    width_px < NARROW_BREAKPOINT_PX
}

pub struct FilterBarRender<'a> {
    pub filter_slot: NodeId,
    pub prev: &'a mut FilterBarHandles,
    pub table: &'a CalendarTable,
    pub has_snapshot: bool,
    pub open_select: Option<OpenFilter>,
    pub available_width: f32,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub struct GridRender<'a> {
    pub grid_slot: NodeId,
    pub table: &'a CalendarTable,
    pub scroll_y: &'a mut f32,
    pub viewport_height: LogicalPx,
    pub time_zone: UtcOffset,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn render_filter_bar(ctx: &mut UiContext<'_>, state: FilterBarRender<'_>) -> FilterBarHandles {
    let FilterBarRender {
        filter_slot,
        prev,
        table,
        has_snapshot,
        open_select,
        available_width,
        actions,
        dispatcher,
        lang,
    } = state;
    let prev_imp_anchor = prev
        .importance_trigger
        .and_then(|node| ctx.window.tree.geometry(node))
        .map(|g| g.world_rect)
        .unwrap_or(LogicalRect::ZERO);
    let prev_date_anchor = prev
        .date_trigger
        .and_then(|node| ctx.window.tree.geometry(node))
        .map(|g| g.world_rect)
        .unwrap_or(LogicalRect::ZERO);
    let prev_country_anchor = prev
        .country_trigger
        .and_then(|node| ctx.window.tree.geometry(node))
        .map(|g| g.world_rect)
        .unwrap_or(LogicalRect::ZERO);

    close_popup(ctx, &mut prev.active_popup);
    clear_children_and_layout_cache(ctx, filter_slot);

    let narrow = is_narrow_width(available_width);
    let gap = if narrow { px(4.0) } else { px(6.0) };
    let imp_w = if narrow {
        px(NARROW_IMPORTANCE_WIDTH_PX)
    } else {
        px(WIDE_IMPORTANCE_WIDTH_PX)
    };
    let date_w = if narrow {
        px(NARROW_DATE_WIDTH_PX)
    } else {
        px(WIDE_DATE_WIDTH_PX)
    };
    let country_w = if narrow {
        px(NARROW_COUNTRY_WIDTH_PX)
    } else {
        px(WIDE_COUNTRY_WIDTH_PX)
    };

    let row = ctx.mount_box(
        filter_slot,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(gap, px(0.0))
            .min_width(px(0.0)),
        VisualStyle::default(),
    );

    let disabled = !has_snapshot;
    let translate = lang.translate();
    let all_label = lang.text("widget.financial_calendar.all");
    let filter = table.filter();

    let importance_name = lang.text("widget.financial_calendar.importance");
    let mut importance_options = Vec::with_capacity(table.available_importances().len() + 1);
    importance_options.push(SelectOption::new(
        SmolStr::new_static("all"),
        all_label.clone(),
    ));
    for &level in table.available_importances() {
        importance_options.push(SelectOption::new(
            SmolStr::new_static(level.choice_id()),
            level.localized_label(lang),
        ));
    }
    let imp_selected = filter.importance.and_then(|selected| {
        table
            .available_importances()
            .iter()
            .position(|&level| level == selected)
            .map(|idx| idx + 1)
    });
    let imp_placeholder = if narrow {
        importance_name.clone()
    } else {
        filter_choice_text(translate, &importance_name, &all_label)
    };
    let imp_value = filter
        .importance
        .map_or_else(|| all_label.clone(), |level| level.localized_label(lang));
    let imp_a11y = filter_choice_text(translate, &importance_name, &imp_value);

    let q_toggle_imp = Rc::clone(actions);
    let wake_toggle_imp = dispatcher.clone();
    let q_select_imp = Rc::clone(actions);
    let wake_select_imp = dispatcher.clone();
    let (imp_trigger, imp_popup) = Select::new(importance_options, imp_selected)
        .size(ControlSize::Xs)
        .width(imp_w)
        .placeholder(imp_placeholder)
        .disabled(disabled)
        .open(
            matches!(open_select, Some(OpenFilter::Importance)),
            prev_imp_anchor,
        )
        .mount_with(
            ctx,
            row,
            move || {
                q_toggle_imp
                    .borrow_mut()
                    .push(UiAction::ToggleFilter(OpenFilter::Importance));
                wake_toggle_imp.wake();
            },
            move |idx| {
                q_select_imp
                    .borrow_mut()
                    .push(UiAction::SelectImportance(idx));
                wake_select_imp.wake();
            },
        );
    ctx.set_a11y(
        imp_trigger,
        accesskit::Role::ComboBox,
        imp_a11y,
        Some(imp_value),
    );

    let date_name = lang.text("common.time");
    let mut date_options = Vec::with_capacity(table.available_dates().len() + 1);
    date_options.push(SelectOption::new(
        SmolStr::new_static("all"),
        all_label.clone(),
    ));
    for &date in table.available_dates() {
        let iso = format_smolstr!("{date}");
        let mut opt = SelectOption::new(iso.clone(), iso);
        if !narrow {
            opt = opt.meta(lang.text(weekday_key(date.weekday())));
        }
        date_options.push(opt);
    }
    let date_selected = filter.date.and_then(|selected| {
        table
            .available_dates()
            .iter()
            .position(|&date| date == selected)
            .map(|idx| idx + 1)
    });
    let date_placeholder = if narrow {
        date_name.clone()
    } else {
        filter_choice_text(translate, &date_name, &all_label)
    };
    let date_value = filter
        .date
        .map_or_else(|| all_label.clone(), |date| format_smolstr!("{date}"));
    let date_a11y = filter_choice_text(translate, &date_name, &date_value);

    let q_toggle_date = Rc::clone(actions);
    let wake_toggle_date = dispatcher.clone();
    let q_select_date = Rc::clone(actions);
    let wake_select_date = dispatcher.clone();
    let (date_trigger, date_popup) = Select::new(date_options, date_selected)
        .size(ControlSize::Xs)
        .width(date_w)
        .placeholder(date_placeholder)
        .disabled(disabled)
        .open(
            matches!(open_select, Some(OpenFilter::Date)),
            prev_date_anchor,
        )
        .mount_with(
            ctx,
            row,
            move || {
                q_toggle_date
                    .borrow_mut()
                    .push(UiAction::ToggleFilter(OpenFilter::Date));
                wake_toggle_date.wake();
            },
            move |idx| {
                q_select_date.borrow_mut().push(UiAction::SelectDate(idx));
                wake_select_date.wake();
            },
        );
    ctx.set_a11y(
        date_trigger,
        accesskit::Role::ComboBox,
        date_a11y,
        Some(date_value),
    );

    let country_name = lang.text("widget.financial_calendar.country");
    let mut country_options = Vec::with_capacity(table.available_countries().len() + 1);
    country_options.push(SelectOption::new(
        SmolStr::new_static("all"),
        all_label.clone(),
    ));
    for country in table.available_countries() {
        country_options.push(SelectOption::new(country.clone(), country.clone()));
    }
    let country_selected = filter.country.as_ref().and_then(|selected| {
        table
            .available_countries()
            .iter()
            .position(|country| country == selected)
            .map(|idx| idx + 1)
    });
    let country_placeholder = if narrow {
        country_name.clone()
    } else {
        filter_choice_text(translate, &country_name, &all_label)
    };
    let country_value = filter.country.clone().unwrap_or(all_label);
    let country_a11y = filter_choice_text(translate, &country_name, &country_value);

    let q_toggle_country = Rc::clone(actions);
    let wake_toggle_country = dispatcher.clone();
    let q_select_country = Rc::clone(actions);
    let wake_select_country = dispatcher.clone();
    let (country_trigger, country_popup) = Select::new(country_options, country_selected)
        .size(ControlSize::Xs)
        .width(country_w)
        .placeholder(country_placeholder)
        .disabled(disabled)
        .open(
            matches!(open_select, Some(OpenFilter::Country)),
            prev_country_anchor,
        )
        .mount_with(
            ctx,
            row,
            move || {
                q_toggle_country
                    .borrow_mut()
                    .push(UiAction::ToggleFilter(OpenFilter::Country));
                wake_toggle_country.wake();
            },
            move |idx| {
                q_select_country
                    .borrow_mut()
                    .push(UiAction::SelectCountry(idx));
                wake_select_country.wake();
            },
        );
    ctx.set_a11y(
        country_trigger,
        accesskit::Role::ComboBox,
        country_a11y,
        Some(country_value),
    );

    let reset_disabled = disabled || filter.is_all();
    let q_reset = Rc::clone(actions);
    let wake_reset = dispatcher.clone();
    IconButton::new(
        IconName::FilterOff,
        lang.text("widget.financial_calendar.reset"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .active(!reset_disabled)
    .disabled(reset_disabled)
    .mount_with(ctx, row, move || {
        q_reset.borrow_mut().push(UiAction::ResetFilters);
        wake_reset.wake();
    });

    if !narrow && has_snapshot {
        ctx.mount_box(
            row,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            VisualStyle::default(),
        );
        let count_text = if filter.is_all() {
            format_smolstr!("{}", table.total_events())
        } else {
            format_smolstr!("{} / {}", table.matched_events(), table.total_events())
        };
        let mut count_style = ctx
            .theme
            .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
        count_style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(
            row,
            count_text,
            count_style,
            LayoutStyle::default().flex_shrink(0.0),
        );
    }

    clear_subtree_layout_cache(ctx, filter_slot);
    FilterBarHandles {
        importance_trigger: Some(imp_trigger),
        date_trigger: Some(date_trigger),
        country_trigger: Some(country_trigger),
        active_popup: imp_popup.or(date_popup).or(country_popup),
    }
}

pub fn render_grid(ctx: &mut UiContext<'_>, state: GridRender<'_>) {
    let GridRender {
        grid_slot,
        table,
        scroll_y,
        viewport_height,
        time_zone,
        actions,
        dispatcher,
        lang,
    } = state;
    clear_children_and_layout_cache(ctx, grid_slot);

    let columns = vec![
        GridColumn::new(
            "importance",
            lang.text("widget.financial_calendar.importance"),
            0.0,
        )
        .fixed(px(COL_IMPORTANCE_WIDTH_PX)),
        GridColumn::new("time", lang.text("common.time"), 0.0).fixed(px(COL_TIME_WIDTH_PX)),
        GridColumn::new(
            "country",
            lang.text("widget.financial_calendar.country"),
            0.0,
        )
        .fixed(px(COL_COUNTRY_WIDTH_PX)),
        GridColumn::new("name", lang.text("widget.financial_calendar.name"), 1.0),
    ];

    let empty = table.is_empty();
    let row_count = if empty { 1 } else { table.len() };
    let row_height = ctx.theme.density.row_height;
    let mut model = DataGridModel::uniform(row_count, row_height, viewport_height);
    if empty {
        *scroll_y = 0.0;
    } else {
        model.scroll_to(px(*scroll_y));
        *scroll_y = model.scroll_y.value();
    }

    let on_scroll: Option<GridScrollCallback> = if empty {
        None
    } else {
        let queue = Rc::clone(actions);
        let wake = dispatcher.clone();
        Some(Rc::new(RefCell::new(move |delta_y: f32| {
            queue.borrow_mut().push(UiAction::ScrollDelta(delta_y));
            wake.wake();
        })))
    };

    let translate = lang.translate();
    let empty_notice = lang.text(table.empty_message_key());
    let grid = DataGrid::new(columns);
    let (grid_root, _, _) = grid.mount_virtual_with(
        ctx,
        grid_slot,
        &model,
        None,
        on_scroll,
        |row_idx| {
            if empty {
                return DataGridRowKind::SpanNotice(empty_notice.clone());
            }
            match table.row(row_idx) {
                Some(CalendarRow::Day(date)) => {
                    DataGridRowKind::SpanHeader(day_label_text(date, translate))
                }
                Some(CalendarRow::Event(_)) | None => DataGridRowKind::Cells,
            }
        },
        |ui, cell, row_idx, col_idx, _| {
            if empty {
                return;
            }
            let Some(event) = table.event(row_idx) else {
                return;
            };
            render_event_cell(ui, cell, event, col_idx, time_zone, lang);
        },
    );

    ctx.set_a11y(
        grid_root,
        accesskit::Role::Grid,
        lang.text("widget.names.financial_calendar"),
        None,
    );

    clear_subtree_layout_cache(ctx, grid_slot);
}

fn render_event_cell(
    ctx: &mut UiContext<'_>,
    cell: NodeId,
    event: &CalendarEvent,
    col_idx: usize,
    time_zone: UtcOffset,
    lang: &LanguageState,
) {
    match col_idx {
        COL_IMPORTANCE => {
            let marks = event.importance.marks();
            let color = importance_color(event.importance, &ctx.theme);
            let dots_row = ctx.mount_box(
                cell,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(4.0), px(0.0)),
                VisualStyle::default(),
            );
            ctx.set_a11y(
                dots_row,
                accesskit::Role::Cell,
                event.importance.localized_label(lang),
                Some(format_smolstr!("{marks}/3")),
            );
            for _ in 0..marks {
                ctx.mount_box(
                    dots_row,
                    LayoutStyle::default()
                        .size(px(DOT_DIAMETER_PX), px(DOT_DIAMETER_PX))
                        .flex_shrink(0.0),
                    VisualStyle::default()
                        .with_background(color)
                        .with_radius(px(DOT_RADIUS_PX)),
                );
            }
        }
        COL_TIME => {
            let time_text = format_time(event, time_zone);
            if !time_text.is_empty() {
                let mut style = ctx
                    .theme
                    .text_style(TextRole::Numeric, ctx.theme.palette.text_secondary);
                style.wrap = TextWrap::NoWrap;
                ctx.mount_text_styled(
                    cell,
                    time_text,
                    style,
                    LayoutStyle::default().flex_shrink(0.0),
                );
            }
        }
        COL_COUNTRY => {
            let (text, color) = if event.country.is_empty() {
                (SmolStr::new_static("—"), ctx.theme.palette.text_dim)
            } else {
                (event.country.clone(), ctx.theme.palette.text_secondary)
            };
            let mut style = ctx.theme.text_style(TextRole::Label, color);
            style.wrap = TextWrap::NoWrap;
            ctx.mount_text_styled(cell, text, style, LayoutStyle::default().flex_shrink(0.0));
        }
        COL_NAME => {
            let row = ctx.mount_box(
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
            let mut name_style = ctx
                .theme
                .text_style(TextRole::Body, ctx.theme.palette.text_primary);
            name_style.wrap = TextWrap::NoWrap;
            name_style.overflow = TextOverflow::Ellipsis;
            name_style.max_lines = Some(1);
            ctx.mount_text_styled(
                row,
                event.name.clone(),
                name_style,
                LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
            );
            if let Some(reference) = &event.reference {
                let mut ref_style = ctx
                    .theme
                    .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
                ref_style.wrap = TextWrap::NoWrap;
                ctx.mount_text_styled(
                    row,
                    reference.clone(),
                    ref_style,
                    LayoutStyle::default().flex_shrink(0.0),
                );
            }
        }
        _ => {}
    }
}
