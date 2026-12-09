use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::language::codes::LanguageCode;
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    chart::ChartContent,
    event::PointerButton,
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalRect, px},
    platform::Dispatcher,
    style::{Cursor, FontSlant, InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    text::{TextAlign, TextOverflow, TextStyle, TextWrap},
    tree::{DirtyFlags, FocusPolicy, NodeId, NodeKind},
};
use ui_kit::prelude::*;
use widget::services::LanguageState;

use crate::{
    model::{self, LabelKind, LabelSize, MapLabel, Projection, VesselDetails},
    palette::MapPalette,
    ship::{SHIP_TYPE_COUNT, SHIP_TYPES, ShipType, ShipTypeFilter},
};

const NARROW_VIEWPORT_WIDTH_PX: f32 = 560.0;
const NARROW_SELECT_WIDTH_PX: f32 = 120.0;
const WIDE_SELECT_WIDTH_PX: f32 = 152.0;
const POPUP_MIN_WIDTH_PX: f32 = 192.0;

const HOVER_CARD_WIDTH_PX: f32 = 248.0;
const HOVER_CARD_MARGIN_PX: f32 = 12.0;
const HOVER_CARD_PADDING_X_PX: f32 = 10.0;
const HOVER_CARD_PADDING_Y_PX: f32 = 8.0;
const HOVER_SINGLE_ROW_HEIGHT_PX: f32 = 16.0;
const HOVER_STACKED_ROW_HEIGHT_PX: f32 = 29.0;
const HOVER_ROW_GAP_PX: f32 = 2.0;

const HUD_MARGIN_PX: f32 = 10.0;
const LEGEND_MAX_WIDTH_PX: f32 = 244.0;
const LEGEND_MIN_HEIGHT_PX: f32 = 270.0;

const COUNTRY_LABEL_SIZE_PX: f32 = 16.0;
const CITY_LABEL_SIZE_PX: f32 = 11.5;
const WATER_LABEL_SIZE_PX: f32 = 11.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UiAction {
    ToggleFilterDropdown,
    SelectFilter(usize),
    ResetView,
    OpenAttribution,
    PointerDown(LogicalPoint),
    PointerMove(LogicalPoint),
    PointerUp(LogicalPoint),
    PointerLeave,
    PointerCancel,
    WheelZoom {
        position: LogicalPoint,
        delta_y: f32,
    },
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

#[derive(Clone, Copy, Debug, Default)]
pub struct ToolbarHandles {
    pub filter_trigger: Option<NodeId>,
    pub active_popup: Option<(NodeId, PopupId)>,
}

#[derive(Clone, Copy, Debug)]
pub struct MapStageHandles {
    pub map_root: NodeId,
    pub chart_node: NodeId,
    pub labels_layer: NodeId,
    pub hud_layer: NodeId,
    pub hover_card_layer: NodeId,
}

pub struct ToolbarRenderInput<'a> {
    pub filter: ShipTypeFilter,
    pub counts: &'a [usize; SHIP_TYPE_COUNT],
    pub total_count: usize,
    pub dropdown_open: bool,
    pub filter_disabled: bool,
    pub reset_disabled: bool,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub struct HudRenderInput<'a> {
    pub visible_count: usize,
    pub present_types: &'a [ShipType],
    pub filter: ShipTypeFilter,
    pub viewport: [f32; 2],
    pub palette: &'a MapPalette,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn reset_view_label(lang: &LanguageState) -> SmolStr {
    match lang.current() {
        LanguageCode::ZhCn => SmolStr::new_static("重置视图"),
        _ => SmolStr::new_static("Reset view"),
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

pub fn remove_node_and_clear_layout(ctx: &mut UiContext<'_>, node: NodeId) {
    if ctx.window.tree.is_alive(node) {
        clear_subtree_layout_cache(ctx, node);
        ctx.window.remove_node(node);
    }
    let root = ctx.window.tree.root();
    ctx.window.layout.clear_cache(root);
    ctx.window.tree.mark_dirty(root, DirtyFlags::LAYOUT);
    ctx.window.mark_scene_dirty();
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

pub fn close_active_popup(ctx: &mut UiContext<'_>, handles: &mut ToolbarHandles) {
    if let Some((node, pid)) = handles.active_popup.take() {
        ctx.window.interaction.popups.close(pid);
        remove_node_and_clear_layout(ctx, node);
    }
}

pub fn render_toolbar(
    ctx: &mut UiContext<'_>,
    toolbar_slot: NodeId,
    handles: &mut ToolbarHandles,
    input: &ToolbarRenderInput<'_>,
) {
    let prev_anchor = handles
        .filter_trigger
        .and_then(|node| ctx.window.tree.geometry(node))
        .map(|geom| geom.world_rect)
        .unwrap_or(LogicalRect::ZERO);

    close_active_popup(ctx, handles);
    clear_children_and_layout_cache(ctx, toolbar_slot);
    handles.filter_trigger = None;

    let mut options = Vec::with_capacity(SHIP_TYPE_COUNT + 1);
    let mut all_opt = SelectOption::new(
        SmolStr::new_static(ShipTypeFilter::All.key()),
        input
            .lang
            .text("widget.global_shipping_chokepoint.filter.all"),
    );
    if input.total_count > 0 {
        all_opt = all_opt.meta(format_smolstr!("{}", input.total_count));
    }
    options.push(all_opt);

    for ship_type in SHIP_TYPES {
        let mut opt = SelectOption::new(
            SmolStr::new_static(ship_type.key()),
            input.lang.text(ship_type.label_key()),
        );
        let count = input.counts[ship_type.index()];
        if count > 0 {
            opt = opt.meta(format_smolstr!("{count}"));
        }
        options.push(opt);
    }

    let selected_idx = Some(input.filter.option_index());
    let current_label = selected_idx
        .and_then(|idx| options.get(idx))
        .map(|opt| opt.label.clone())
        .unwrap_or_else(|| {
            input
                .lang
                .text("widget.global_shipping_chokepoint.filter.all")
        });

    let select_width = if ctx.window.viewport.width.value() < NARROW_VIEWPORT_WIDTH_PX {
        NARROW_SELECT_WIDTH_PX
    } else {
        WIDE_SELECT_WIDTH_PX
    };

    let q_toggle = Rc::clone(input.actions);
    let d_toggle = input.dispatcher.clone();
    let q_select = Rc::clone(input.actions);
    let d_select = input.dispatcher.clone();

    let (trigger, popup) = Select::new(options, selected_idx)
        .size(ControlSize::Xs)
        .width(px(select_width))
        .placeholder(
            input
                .lang
                .text("widget.global_shipping_chokepoint.filter.title"),
        )
        .disabled(input.filter_disabled)
        .open(input.dropdown_open && !input.filter_disabled, prev_anchor)
        .mount_with(
            ctx,
            toolbar_slot,
            move || {
                q_toggle.borrow_mut().push(UiAction::ToggleFilterDropdown);
                d_toggle.wake();
            },
            move |idx| {
                q_select.borrow_mut().push(UiAction::SelectFilter(idx));
                d_select.wake();
            },
        );

    if let Some(old_layout) = ctx.window.tree.layout_style(trigger) {
        let clipped = (**old_layout).clone().overflow_hidden();
        let _ = ctx.window.tree.set_layout_style(trigger, Arc::new(clipped));
    }
    let trigger_children: Vec<NodeId> = ctx.window.tree.children(trigger).collect();
    for child in trigger_children {
        if matches!(ctx.window.tree.kind(child), Some(NodeKind::Text(_))) {
            let _ = ctx.window.tree.set_layout_style(
                child,
                Arc::new(
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .min_width(px(0.0)),
                ),
            );
            if let Some(content) = ctx.window.texts.get_mut(child)
                && let Some(style) = content.style_override.as_mut()
            {
                style.wrap = TextWrap::NoWrap;
                style.overflow = TextOverflow::Ellipsis;
                style.max_lines = Some(1);
            }
        }
    }

    if let Some((popup_node, _)) = popup {
        let popup_width = select_width.max(POPUP_MIN_WIDTH_PX);
        let max_popup_h = (ctx.window.viewport.height.value() - 32.0).max(160.0);
        let _ = ctx.window.tree.set_layout_style(
            popup_node,
            Arc::new(
                LayoutStyle::default()
                    .absolute()
                    .column()
                    .width(px(popup_width))
                    .max_size(px(popup_width), px(max_popup_h))
                    .padding(LogicalEdges::all(px(4.0)))
                    .gap(px(0.0), px(2.0))
                    .overflow_hidden(),
            ),
        );
        let rows: Vec<NodeId> = ctx.window.tree.children(popup_node).collect();
        for row in rows {
            if let Some(row_layout) = ctx.window.tree.layout_style(row) {
                let updated = (**row_layout)
                    .clone()
                    .height(px(22.0))
                    .gap(px(6.0), px(0.0))
                    .overflow_hidden();
                let _ = ctx.window.tree.set_layout_style(row, Arc::new(updated));
            }
            let row_children: Vec<NodeId> = ctx.window.tree.children(row).collect();
            for (idx, child) in row_children.into_iter().enumerate() {
                if matches!(ctx.window.tree.kind(child), Some(NodeKind::Text(_))) {
                    let layout = if idx == 0 {
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .min_width(px(0.0))
                    } else {
                        LayoutStyle::default().flex_shrink(0.0)
                    };
                    let _ = ctx.window.tree.set_layout_style(child, Arc::new(layout));
                    if let Some(content) = ctx.window.texts.get_mut(child)
                        && let Some(style) = content.style_override.as_mut()
                    {
                        style.wrap = TextWrap::NoWrap;
                        style.overflow = TextOverflow::Ellipsis;
                        style.max_lines = Some(1);
                    }
                }
            }
        }
    }

    ctx.set_a11y(
        trigger,
        accesskit::Role::ComboBox,
        format_smolstr!(
            "{}: {current_label}",
            input
                .lang
                .text("widget.global_shipping_chokepoint.filter.title")
        ),
        Some(current_label),
    );
    handles.filter_trigger = Some(trigger);
    handles.active_popup = popup;

    let q_reset = Rc::clone(input.actions);
    let d_reset = input.dispatcher.clone();
    IconButton::new(IconName::Compass, reset_view_label(input.lang))
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .disabled(input.reset_disabled)
        .mount_with(ctx, toolbar_slot, move || {
            q_reset.borrow_mut().push(UiAction::ResetView);
            d_reset.wake();
        });

    clear_subtree_layout_cache(ctx, toolbar_slot);
}

pub fn mount_map_stage(
    ctx: &mut UiContext<'_>,
    body_slot: NodeId,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) -> MapStageHandles {
    clear_children_and_layout_cache(ctx, body_slot);
    let palette = MapPalette::resolve(&ctx.theme);

    let map_root = ctx.mount_box(
        body_slot,
        LayoutStyle::default()
            .fill()
            .min_size(px(0.0), px(0.0))
            .relative()
            .overflow_hidden(),
        VisualStyle::default().with_background(palette.ocean),
    );
    ctx.set_a11y(
        map_root,
        accesskit::Role::Region,
        lang.text("widget.names.global_shipping_chokepoint"),
        None,
    );
    ctx.set_cursor(map_root, Cursor::Grab);
    wire_map_pointer_events(ctx, map_root, actions, dispatcher);

    let chart_node = ctx.mount_chart(
        map_root,
        ChartContent::new(),
        LayoutStyle::default().absolute().inset_all(px(0.0)),
    );
    ctx.set_z_index(chart_node, 0);

    let labels_layer = ctx.mount_box(
        map_root,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.set_z_index(labels_layer, 2);
    set_pointer_events(ctx, labels_layer, false);

    let hud_layer = ctx.mount_box(
        map_root,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.set_z_index(hud_layer, 20);
    set_pointer_events(ctx, hud_layer, false);

    let hover_card_layer = ctx.mount_box(
        map_root,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.set_z_index(hover_card_layer, 40);
    set_pointer_events(ctx, hover_card_layer, false);

    clear_subtree_layout_cache(ctx, body_slot);
    MapStageHandles {
        map_root,
        chart_node,
        labels_layer,
        hud_layer,
        hover_card_layer,
    }
}

pub fn update_map_stage_backdrop(
    ctx: &mut UiContext<'_>,
    stage: MapStageHandles,
    palette: &MapPalette,
    visible_count: usize,
    zoom: f32,
    dragging: bool,
    lang: &LanguageState,
) {
    let _ = ctx.window.tree.set_visual_style(
        stage.map_root,
        Arc::new(VisualStyle::default().with_background(palette.ocean)),
    );
    ctx.set_cursor(
        stage.map_root,
        if dragging {
            Cursor::Grabbing
        } else {
            Cursor::Grab
        },
    );
    ctx.set_a11y(
        stage.map_root,
        accesskit::Role::Region,
        lang.text("widget.names.global_shipping_chokepoint"),
        Some(format_smolstr!("{visible_count} · {zoom:.1}x")),
    );
    ctx.window.mark_scene_dirty();
}

pub fn update_map_chart(ctx: &mut UiContext<'_>, stage: MapStageHandles, content: ChartContent) {
    ctx.window.charts.set(stage.chart_node, content);
    ctx.window
        .tree
        .mark_dirty(stage.chart_node, DirtyFlags::PAINT);
    ctx.window.mark_scene_dirty();
}

pub fn render_map_labels(
    ctx: &mut UiContext<'_>,
    stage: MapStageHandles,
    projection: Projection,
    palette: &MapPalette,
    lang: &LanguageState,
) {
    clear_children_and_layout_cache(ctx, stage.labels_layer);
    if !projection.drawable() {
        return;
    }

    let placed = model::place_labels(projection, |label: &MapLabel, kind: LabelKind| {
        let text = localized_label_text(lang, label.key, kind);
        estimate_label_size(text.as_str(), kind)
    });

    for label in placed {
        let text = localized_label_text(lang, label.key, label.kind);
        let style = label_text_style(label.kind, palette);
        let left = (label.at[0] - label.size.width * 0.5).round();
        let top = (label.at[1] - label.size.height * 0.5).round();
        ctx.mount_text_styled(
            stage.labels_layer,
            text,
            style,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(left), px(top))
                .size(px(label.size.width), px(label.size.height)),
        );
    }

    clear_subtree_layout_cache(ctx, stage.labels_layer);
}

pub fn render_hud(ctx: &mut UiContext<'_>, stage: MapStageHandles, input: &HudRenderInput<'_>) {
    clear_children_and_layout_cache(ctx, stage.hud_layer);

    let [vw, vh] = input.viewport;
    if vw <= 1.0 || vh <= 1.0 {
        return;
    }

    let credit_text = input
        .lang
        .text("widget.global_shipping_chokepoint.attribution");
    let credit_h = 20.0f32;
    let credit_top = (vh - HUD_MARGIN_PX - credit_h).max(HUD_MARGIN_PX);

    let credit_bg = blend_over(
        ctx.theme.palette.glass_panel.with_opacity(0.86),
        input.palette.ocean,
    );
    let credit_btn = ctx.mount_box(
        stage.hud_layer,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(HUD_MARGIN_PX), px(credit_top))
            .row()
            .height(px(credit_h))
            .padding(LogicalEdges::xy(px(7.0), px(0.0)))
            .align_center()
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(credit_bg)
            .with_radius(ctx.theme.radius.control)
            .with_border(px(1.0), ctx.theme.palette.panel_rim.base_hairline),
    );
    let _ = ctx.window.tree.set_inherited_patch(
        credit_btn,
        InheritedPatch {
            pointer_events: InheritValue::Value(true),
            cursor: InheritValue::Value(Cursor::Pointer),
            ..Default::default()
        },
    );
    ctx.set_focusable(credit_btn, FocusPolicy::TabStop);
    ctx.set_a11y(credit_btn, accesskit::Role::Link, credit_text.clone(), None);
    wire_attribution_click(ctx, credit_btn, input.actions, input.dispatcher);

    let mut credit_style = ctx
        .theme
        .text_style(TextRole::Micro, ctx.theme.palette.text_secondary);
    credit_style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(
        credit_btn,
        credit_text,
        credit_style,
        LayoutStyle::default().flex_shrink(0.0),
    );

    let show_legend = !input.present_types.is_empty() && vh >= LEGEND_MIN_HEIGHT_PX && vw >= 360.0;
    let legend_max_types = if vh < 440.0 { 6 } else { SHIP_TYPE_COUNT };
    let legend_types = &input.present_types[..input.present_types.len().min(legend_max_types)];

    let hud_width = if vw < 480.0 {
        172.0f32
    } else {
        LEGEND_MAX_WIDTH_PX
    };
    let count_card_h = 26.0f32;
    let legend_rows = if show_legend {
        legend_types.len().div_ceil(2)
    } else {
        0
    };
    let legend_card_h = if show_legend {
        26.0 + (legend_rows as f32 * 18.0) + 10.0
    } else {
        0.0
    };
    let stack_gap = if show_legend { 6.0f32 } else { 0.0f32 };
    let total_stack_h = count_card_h + stack_gap + legend_card_h;

    let hud_left = (vw - HUD_MARGIN_PX - hud_width).max(HUD_MARGIN_PX);
    let hud_top = (vh - HUD_MARGIN_PX - total_stack_h).max(HUD_MARGIN_PX);

    let stack = ctx.mount_box(
        stage.hud_layer,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(hud_left), px(hud_top))
            .column()
            .width(px(hud_width))
            .gap(px(0.0), px(6.0)),
        VisualStyle::default(),
    );
    set_pointer_events(ctx, stack, false);

    let hud_bg = blend_over(
        ctx.theme.palette.glass_panel.with_opacity(0.90),
        input.palette.ocean,
    );
    let hud_visual = VisualStyle::default()
        .with_background(hud_bg)
        .with_radius(ctx.theme.radius.panel)
        .with_border(px(1.0), ctx.theme.palette.panel_rim.base_hairline)
        .with_shadow(ctx.theme.palette.panel_shadow);

    let count_label = input
        .lang
        .text("widget.global_shipping_chokepoint.vessel_count_label");
    let count_value = format_smolstr!("{}", input.visible_count);

    let count_card = ctx.mount_box(
        stack,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(count_card_h))
            .padding(LogicalEdges::xy(px(10.0), px(0.0)))
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0))
            .overflow_hidden(),
        hud_visual.clone(),
    );
    ctx.set_a11y(
        count_card,
        accesskit::Role::Status,
        count_label.clone(),
        Some(count_value.clone()),
    );
    let mut count_label_style = ctx
        .theme
        .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
    count_label_style.wrap = TextWrap::NoWrap;
    count_label_style.overflow = TextOverflow::Ellipsis;
    count_label_style.max_lines = Some(1);
    ctx.mount_text_styled(
        count_card,
        count_label,
        count_label_style,
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    );
    let mut count_num_style = ctx
        .theme
        .text_style(TextRole::Numeric, ctx.theme.palette.text_primary);
    count_num_style.font_weight = 600;
    count_num_style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(
        count_card,
        count_value,
        count_num_style,
        LayoutStyle::default().flex_shrink(0.0),
    );

    if show_legend {
        let legend_card = ctx.mount_box(
            stack,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(10.0), px(8.0)))
                .gap(px(0.0), px(4.0))
                .overflow_hidden(),
            hud_visual,
        );
        let legend_title = input
            .lang
            .text("widget.global_shipping_chokepoint.legend.title");
        ctx.set_a11y(
            legend_card,
            accesskit::Role::Region,
            legend_title.clone(),
            None,
        );
        let mut title_style = ctx
            .theme
            .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
        title_style.font_weight = 600;
        title_style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(
            legend_card,
            legend_title,
            title_style,
            LayoutStyle::default().flex_shrink(0.0),
        );

        for chunk in legend_types.chunks(2) {
            let row = ctx.mount_box(
                legend_card,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(16.0))
                    .align_center()
                    .gap(px(8.0), px(0.0)),
                VisualStyle::default(),
            );
            for &ship_type in chunk {
                let matched = input.filter.matches(ship_type);
                let swatch_color = if matched {
                    input.palette.ships[ship_type.index()]
                } else {
                    ctx.theme.palette.text_dim
                };
                let label_color = if matched {
                    ctx.theme.palette.text_primary
                } else {
                    ctx.theme.palette.text_dim
                };
                let item = ctx.mount_box(
                    row,
                    LayoutStyle::default()
                        .row()
                        .flex_grow(1.0)
                        .min_width(px(0.0))
                        .align_center()
                        .gap(px(5.0), px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                ctx.mount_box(
                    item,
                    LayoutStyle::default()
                        .size(px(7.0), px(7.0))
                        .flex_shrink(0.0),
                    VisualStyle::default()
                        .with_background(swatch_color)
                        .with_radius(px(2.0)),
                );
                let mut item_style = ctx.theme.text_style(TextRole::Micro, label_color);
                item_style.wrap = TextWrap::NoWrap;
                item_style.overflow = TextOverflow::Ellipsis;
                item_style.max_lines = Some(1);
                ctx.mount_text_styled(
                    item,
                    input.lang.text(ship_type.label_key()),
                    item_style,
                    LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
                );
            }
            if chunk.len() == 1 {
                ctx.mount_box(
                    row,
                    LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
                    VisualStyle::default(),
                );
            }
        }
    }

    clear_subtree_layout_cache(ctx, stage.hud_layer);
}

pub fn render_hover_card(
    ctx: &mut UiContext<'_>,
    stage: MapStageHandles,
    details: Option<(&VesselDetails, [f32; 2])>,
    viewport: [f32; 2],
    palette: &MapPalette,
    lang: &LanguageState,
) {
    clear_children_and_layout_cache(ctx, stage.hover_card_layer);

    let Some((details, anchor)) = details else {
        return;
    };
    let [vw, vh] = viewport;
    if vw <= 1.0 || vh <= 1.0 {
        return;
    }

    let card_w = HOVER_CARD_WIDTH_PX.min((vw - 16.0).max(160.0));
    let natural_h = HOVER_CARD_PADDING_Y_PX * 2.0
        + HOVER_SINGLE_ROW_HEIGHT_PX * 14.0
        + HOVER_STACKED_ROW_HEIGHT_PX * 2.0
        + HOVER_ROW_GAP_PX * 15.0;
    let card_h = natural_h.min((vh - 16.0).max(80.0));

    let left = if anchor[0] + HOVER_CARD_MARGIN_PX + card_w <= vw - 6.0 {
        anchor[0] + HOVER_CARD_MARGIN_PX
    } else {
        (anchor[0] - HOVER_CARD_MARGIN_PX - card_w).clamp(6.0, (vw - card_w - 6.0).max(6.0))
    };
    let top = (anchor[1] - card_h * 0.5).clamp(6.0, (vh - card_h - 6.0).max(6.0));

    let card_bg = blend_over(
        ctx.theme.palette.glass_overlay.with_opacity(0.95),
        palette.ocean,
    );
    let card = ctx.mount_box(
        stage.hover_card_layer,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(left.round()), px(top.round()))
            .column()
            .size(px(card_w), px(card_h))
            .padding(LogicalEdges::xy(
                px(HOVER_CARD_PADDING_X_PX),
                px(HOVER_CARD_PADDING_Y_PX),
            ))
            .gap(px(0.0), px(HOVER_ROW_GAP_PX))
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(card_bg)
            .with_radius(ctx.theme.radius.overlay)
            .with_border(px(1.0), ctx.theme.palette.overlay_rim.base_hairline)
            .with_rim(ctx.theme.palette.overlay_rim)
            .with_shadow(ctx.theme.palette.overlay_shadow),
    );
    set_pointer_events(ctx, card, false);

    let a11y_label = details.name.clone().unwrap_or_else(|| details.mmsi.clone());
    ctx.set_a11y(card, accesskit::Role::Tooltip, a11y_label, None);

    let rows = details.hover_rows(lang);
    for (index, (label, value)) in rows.into_iter().enumerate() {
        let is_stacked = index >= 14;
        if is_stacked {
            let row = ctx.mount_box(
                card,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .height(px(HOVER_STACKED_ROW_HEIGHT_PX))
                    .gap(px(0.0), px(1.0))
                    .flex_shrink(0.0)
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let mut label_style = ctx
                .theme
                .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
            label_style.wrap = TextWrap::NoWrap;
            label_style.overflow = TextOverflow::Ellipsis;
            label_style.max_lines = Some(1);
            ctx.mount_text_styled(
                row,
                label,
                label_style,
                LayoutStyle::default().width_percent(1.0).height(px(13.0)),
            );

            let mut value_style = ctx
                .theme
                .text_style(TextRole::Micro, ctx.theme.palette.text_primary);
            value_style.tabular_nums = true;
            value_style.wrap = TextWrap::NoWrap;
            value_style.overflow = TextOverflow::Ellipsis;
            value_style.max_lines = Some(1);
            ctx.mount_text_styled(
                row,
                value,
                value_style,
                LayoutStyle::default().width_percent(1.0).height(px(14.0)),
            );
        } else {
            let row = ctx.mount_box(
                card,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(HOVER_SINGLE_ROW_HEIGHT_PX))
                    .align_center()
                    .justify_between()
                    .gap(px(8.0), px(0.0))
                    .flex_shrink(0.0)
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let mut label_style = ctx
                .theme
                .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
            label_style.wrap = TextWrap::NoWrap;
            ctx.mount_text_styled(
                row,
                label,
                label_style,
                LayoutStyle::default().flex_shrink(0.0),
            );

            let mut value_style = ctx
                .theme
                .text_style(TextRole::Micro, ctx.theme.palette.text_primary);
            value_style.align = TextAlign::End;
            value_style.wrap = TextWrap::NoWrap;
            value_style.overflow = TextOverflow::Ellipsis;
            value_style.max_lines = Some(1);
            if index == 0 {
                value_style.font_weight = 600;
            }
            ctx.mount_text_styled(
                row,
                value,
                value_style,
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_width(px(0.0)),
            );
        }
    }

    clear_subtree_layout_cache(ctx, stage.hover_card_layer);
}

fn localized_label_text(lang: &LanguageState, key: &str, kind: LabelKind) -> SmolStr {
    let raw = lang.text(key);
    match kind {
        LabelKind::Country => SmolStr::new(raw.to_uppercase()),
        LabelKind::Water | LabelKind::City => raw,
    }
}

fn estimate_label_size(text: &str, kind: LabelKind) -> LabelSize {
    let font_size = match kind {
        LabelKind::Country => COUNTRY_LABEL_SIZE_PX,
        LabelKind::City => CITY_LABEL_SIZE_PX,
        LabelKind::Water => WATER_LABEL_SIZE_PX,
    };
    let mut width = 10.0f32;
    for ch in text.chars() {
        width += if ch.is_ascii() {
            font_size * 0.68
        } else {
            font_size * 1.15
        };
    }
    LabelSize {
        width: width.ceil(),
        height: (font_size * 1.35).ceil(),
    }
}

fn label_text_style(kind: LabelKind, palette: &MapPalette) -> TextStyle {
    let (size, weight, slant, color) = match kind {
        LabelKind::Country => (
            px(COUNTRY_LABEL_SIZE_PX),
            700,
            FontSlant::Italic,
            palette.country_label,
        ),
        LabelKind::City => (
            px(CITY_LABEL_SIZE_PX),
            500,
            FontSlant::Normal,
            palette.city_label,
        ),
        LabelKind::Water => (
            px(WATER_LABEL_SIZE_PX),
            400,
            FontSlant::Italic,
            palette.water_label,
        ),
    };
    let mut style = TextStyle::default()
        .with_size(size)
        .with_weight(weight)
        .with_color(color)
        .with_wrap(TextWrap::NoWrap);
    style.font_slant = slant;
    style.align = TextAlign::Center;
    style.overflow = TextOverflow::Clip;
    style.max_lines = Some(1);
    style
}

fn set_pointer_events(ctx: &mut UiContext<'_>, node: NodeId, enabled: bool) {
    let _ = ctx.window.tree.set_inherited_patch(
        node,
        InheritedPatch {
            pointer_events: InheritValue::Value(enabled),
            ..Default::default()
        },
    );
}

fn wire_attribution_click(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
) {
    let q_click = Rc::clone(actions);
    let d_click = dispatcher.clone();
    wire_click_handler(ctx, node, false, move || {
        q_click.borrow_mut().push(UiAction::OpenAttribution);
        d_click.wake();
    });
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        ctx.window
            .interaction
            .on_event(node, phase, move |ev| match ev.event {
                RoutedEvent::PointerDown { .. } | RoutedEvent::PointerUp { .. } => {
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            });
    }
}

fn wire_map_pointer_events(
    ctx: &mut UiContext<'_>,
    map_root: NodeId,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
) {
    let q = Rc::clone(actions);
    let d = dispatcher.clone();
    let handler = Rc::new(RefCell::new(
        move |ev: &ui_core::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                ..
            } => {
                q.borrow_mut().push(UiAction::PointerDown(position));
                d.wake();
                Propagation::Stop
            }
            RoutedEvent::PointerMove { position, .. } | RoutedEvent::PointerEnter { position } => {
                q.borrow_mut().push(UiAction::PointerMove(position));
                d.wake();
                Propagation::Continue
            }
            RoutedEvent::PointerUp {
                position,
                button: PointerButton::Primary,
                ..
            } => {
                q.borrow_mut().push(UiAction::PointerUp(position));
                d.wake();
                Propagation::Stop
            }
            RoutedEvent::PointerLeave => {
                q.borrow_mut().push(UiAction::PointerLeave);
                d.wake();
                Propagation::Continue
            }
            RoutedEvent::PointerCancel => {
                q.borrow_mut().push(UiAction::PointerCancel);
                d.wake();
                Propagation::Continue
            }
            RoutedEvent::Scroll {
                position, delta_y, ..
            } => {
                q.borrow_mut()
                    .push(UiAction::WheelZoom { position, delta_y });
                d.wake();
                Propagation::Stop
            }
            _ => Propagation::Continue,
        },
    ));

    let h_target = Rc::clone(&handler);
    ctx.window
        .interaction
        .on_event(map_root, EventPhase::Target, move |ev| {
            (h_target.borrow_mut())(ev)
        });
    ctx.window
        .interaction
        .on_event(map_root, EventPhase::Bubble, move |ev| {
            (handler.borrow_mut())(ev)
        });
}
