use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    chart::ChartContent,
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, px},
    platform::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::{TextAlign, TextOverflow, TextStyle, TextWrap},
    tree::{DirtyFlags, NodeId},
};
use ui_kit::prelude::*;
use widget::services::LanguageState;

use crate::{
    chart::{
        AxisTickLabel, BuiltEtfChart, EtfKpiSnapshot, flow_value_color, net_assets_series_color,
    },
    model::{EtfAsset, EtfFundSelection, EtfWindow},
};

pub const NARROW_BREAKPOINT_PX: f32 = 520.0;
pub const LEFT_AXIS_WIDTH_PX: f32 = 56.0;
pub const RIGHT_AXIS_WIDTH_PX: f32 = 56.0;
pub const NARROW_AXIS_WIDTH_PX: f32 = 46.0;
pub const CONTROLS_HEIGHT_PX: f32 = 34.0;
pub const KPI_HEIGHT_PX: f32 = 52.0;
pub const LEGEND_HEIGHT_PX: f32 = 20.0;
pub const X_AXIS_HEIGHT_PX: f32 = 22.0;
const X_TICK_LABEL_WIDTH_PX: f32 = 46.0;

#[derive(Clone, Debug)]
pub enum UiAction {
    Refresh,
    SelectAsset(EtfAsset),
    ToggleFundPopup,
    SelectFund(usize),
    ToggleWindowPopup,
    SelectWindow(usize),
    PointerMove(LogicalPoint),
    PointerLeave,
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenSelect {
    Fund,
    Window,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ToolbarHandles {
    pub countdown_pill: Option<NodeId>,
    pub countdown_text: Option<NodeId>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ControlsHandles {
    pub fund_trigger: Option<NodeId>,
    pub window_trigger: Option<NodeId>,
    pub active_popup: Option<(NodeId, PopupId)>,
}

pub struct BodyShell {
    pub body_root: NodeId,
    pub controls_bar: NodeId,
    pub controls_divider: NodeId,
    pub kpi_strip: NodeId,
    pub empty_body_slot: NodeId,
    pub chart_section: NodeId,
    pub legend_strip: NodeId,
    pub plot_row: NodeId,
    pub left_axis_col: NodeId,
    pub left_divider: NodeId,
    pub plot_canvas_box: NodeId,
    pub chart_node: NodeId,
    pub tooltip_host: NodeId,
    pub right_divider: NodeId,
    pub right_axis_col: NodeId,
    pub x_divider: NodeId,
    pub x_axis_row: NodeId,
}

pub fn body_surface_color(theme: &Theme) -> ui_core::color::Color {
    blend_over(theme.palette.glass_panel, theme.palette.canvas)
}

pub fn clear_children_and_layout_cache(ctx: &mut UiContext<'_>, parent: NodeId) {
    let children: Vec<NodeId> = ctx.window.tree.children(parent).collect();
    for child in children {
        remove_subtree_clean(ctx, child);
    }
    invalidate_ancestors_layout(ctx, parent);
}

pub fn remove_subtree_clean(ctx: &mut UiContext<'_>, root: NodeId) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        ctx.window.layout.clear_cache(node);
        let mut child = ctx.window.tree.first_child(node);
        while let Some(next) = child {
            stack.push(next);
            child = ctx.window.tree.next_sibling(next);
        }
    }
    ctx.window.remove_node(root);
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

pub fn invalidate_ancestors_layout(ctx: &mut UiContext<'_>, start: NodeId) {
    let mut cursor = Some(start);
    while let Some(node) = cursor {
        ctx.window.layout.clear_cache(node);
        cursor = ctx.window.tree.parent(node);
    }
    let root = ctx.window.tree.root();
    ctx.window
        .tree
        .mark_dirty(root, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
    ctx.window.mark_scene_dirty();
}

pub fn estimate_plot_size(viewport: LogicalSize, show_net_assets: bool) -> LogicalSize {
    let is_narrow = viewport.width.value() < NARROW_BREAKPOINT_PX;
    let axis_w = if is_narrow {
        NARROW_AXIS_WIDTH_PX
    } else {
        LEFT_AXIS_WIDTH_PX
    };
    let right_w = if show_net_assets { axis_w + 1.0 } else { 0.0 };
    let w = (viewport.width.value() - (axis_w + 1.0) - right_w - 20.0).max(120.0);
    let h = (viewport.height.value()
        - 34.0
        - CONTROLS_HEIGHT_PX
        - KPI_HEIGHT_PX
        - LEGEND_HEIGHT_PX
        - X_AXIS_HEIGHT_PX
        - 24.0)
        .max(88.0);
    LogicalSize::new(px(w), px(h))
}

pub fn mount_body_shell(
    ctx: &mut UiContext<'_>,
    body_slot: NodeId,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) -> BodyShell {
    clear_children_and_layout_cache(ctx, body_slot);
    let bg = body_surface_color(&ctx.theme);
    let divider = ctx.theme.palette.divider;

    let body_root = ctx.mount_box(
        body_slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_background(bg),
    );

    let controls_bar = ctx.mount_box(
        body_root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(CONTROLS_HEIGHT_PX))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .align_center()
            .justify_between()
            .gap(px(6.0), px(0.0))
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let controls_divider = ctx.mount_box(
        body_root,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(divider),
    );

    let kpi_strip = ctx.mount_box(
        body_root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(8.0), px(6.0)))
            .gap(px(6.0), px(0.0))
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let empty_body_slot = ctx.mount_box(
        body_root,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .width_percent(1.0)
            .min_size(px(0.0), px(0.0))
            .align_center()
            .justify_center()
            .padding(LogicalEdges::all(px(16.0)))
            .display_none(),
        VisualStyle::default(),
    );

    let chart_section = ctx.mount_box(
        body_root,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .width_percent(1.0)
            .min_size(px(0.0), px(0.0))
            .padding(LogicalEdges::xy(px(8.0), px(2.0)))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let legend_strip = ctx.mount_box(
        chart_section,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(LEGEND_HEIGHT_PX))
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0))
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let plot_row = ctx.mount_box(
        chart_section,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .width_percent(1.0)
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let left_axis_col = ctx.mount_box(
        plot_row,
        LayoutStyle::default()
            .width(px(LEFT_AXIS_WIDTH_PX))
            .height_percent(1.0)
            .relative()
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let left_divider = ctx.mount_box(
        plot_row,
        LayoutStyle::default()
            .width(px(1.0))
            .height_percent(1.0)
            .flex_shrink(0.0),
        VisualStyle::default().with_background(divider),
    );

    let plot_canvas_box = ctx.mount_box(
        plot_row,
        LayoutStyle::default()
            .flex_grow(1.0)
            .height_percent(1.0)
            .min_size(px(0.0), px(0.0))
            .relative()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.set_a11y(
        plot_canvas_box,
        accesskit::Role::Canvas,
        lang.text("widget.cryptocurrency_etf.chart"),
        None,
    );
    wire_chart_events(ctx, plot_canvas_box, Rc::clone(actions), dispatcher.clone());

    let chart_node = ctx.mount_chart(
        plot_canvas_box,
        ChartContent::default(),
        LayoutStyle::default().fill(),
    );

    let tooltip_host = ctx.mount_box(
        plot_canvas_box,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    if let Ok(rare) = ctx.window.tree.rare_mut(tooltip_host) {
        rare.pointer_transparent = true;
    }

    let right_divider = ctx.mount_box(
        plot_row,
        LayoutStyle::default()
            .width(px(1.0))
            .height_percent(1.0)
            .flex_shrink(0.0),
        VisualStyle::default().with_background(divider),
    );

    let right_axis_col = ctx.mount_box(
        plot_row,
        LayoutStyle::default()
            .width(px(RIGHT_AXIS_WIDTH_PX))
            .height_percent(1.0)
            .relative()
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let x_divider = ctx.mount_box(
        chart_section,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(divider),
    );

    let x_axis_row = ctx.mount_box(
        chart_section,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(X_AXIS_HEIGHT_PX))
            .relative()
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default(),
    );

    BodyShell {
        body_root,
        controls_bar,
        controls_divider,
        kpi_strip,
        empty_body_slot,
        chart_section,
        legend_strip,
        plot_row,
        left_axis_col,
        left_divider,
        plot_canvas_box,
        chart_node,
        tooltip_host,
        right_divider,
        right_axis_col,
        x_divider,
        x_axis_row,
    }
}

fn wire_chart_events(
    ctx: &mut UiContext<'_>,
    plot_node: NodeId,
    actions: UiActionQueue,
    wake: Dispatcher,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui_core::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerMove { position, .. } | RoutedEvent::PointerEnter { position } => {
                actions.borrow_mut().push(UiAction::PointerMove(position));
                wake.wake();
                Propagation::Continue
            }
            RoutedEvent::PointerLeave | RoutedEvent::PointerCancel => {
                actions.borrow_mut().push(UiAction::PointerLeave);
                wake.wake();
                Propagation::Continue
            }
            _ => Propagation::Continue,
        },
    ));
    let h_target = Rc::clone(&handler);
    ctx.window
        .interaction
        .on_event(plot_node, EventPhase::Target, move |ev, _| {
            (h_target.borrow_mut())(ev)
        });
    ctx.window
        .interaction
        .on_event(plot_node, EventPhase::Bubble, move |ev, _| {
            (handler.borrow_mut())(ev)
        });
}

pub fn render_toolbar(
    ctx: &mut UiContext<'_>,
    toolbar_slot: NodeId,
    countdown_label: Option<&SmolStr>,
    refresh_disabled: bool,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) -> ToolbarHandles {
    clear_children_and_layout_cache(ctx, toolbar_slot);

    let mut countdown_pill = None;
    let mut countdown_text = None;

    if let Some(label) = countdown_label {
        let pill = ContentBox::new()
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
        let text_node = ctx.mount_text_styled(
            pill,
            label.clone(),
            style,
            LayoutStyle::default().flex_shrink(0.0),
        );
        countdown_pill = Some(pill);
        countdown_text = Some(text_node);
    }

    let action_queue = Rc::clone(actions);
    let wake = dispatcher.clone();
    IconButton::new(
        IconName::Refresh,
        lang.text("widget.cryptocurrency_etf.refresh_now"),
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
    label: &SmolStr,
) -> bool {
    let Some(text_node) = handles.countdown_text else {
        return false;
    };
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
            rare.a11y_value = Some(label.clone());
        }
        ctx.window.mark_scene_dirty();
    }
    changed
}

pub struct ControlsRenderInput<'a> {
    pub asset: EtfAsset,
    pub fund: &'a EtfFundSelection,
    pub available_funds: &'a [SmolStr],
    pub window: EtfWindow,
    pub open_select: Option<OpenSelect>,
    pub prev_fund_anchor: LogicalRect,
    pub prev_window_anchor: LogicalRect,
    pub is_narrow: bool,
    pub selectors_disabled: bool,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn render_controls(
    ctx: &mut UiContext<'_>,
    controls_bar: NodeId,
    input: ControlsRenderInput<'_>,
) -> ControlsHandles {
    clear_children_and_layout_cache(ctx, controls_bar);

    let pad_x = if input.is_narrow { px(6.0) } else { px(8.0) };
    let _ = ctx.window.tree.set_layout_style(
        controls_bar,
        Arc::new(
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(CONTROLS_HEIGHT_PX))
                .padding(LogicalEdges::xy(pad_x, px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
        ),
    );

    let asset_items: Vec<TabItem> = EtfAsset::ALL
        .iter()
        .map(|asset| TabItem::new(asset.id(), asset.label()))
        .collect();
    let active_asset_idx = input.asset.index();
    let q_asset = Rc::clone(input.actions);
    let wake_asset = input.dispatcher.clone();
    let (asset_bar, _) = TabBar::new(asset_items, active_asset_idx)
        .style(TabStyle::Segmented)
        .mount_with(ctx, controls_bar, move |idx| {
            if let Some(&chosen) = EtfAsset::ALL.get(idx) {
                q_asset.borrow_mut().push(UiAction::SelectAsset(chosen));
                wake_asset.wake();
            }
        });
    ctx.set_a11y(
        asset_bar,
        accesskit::Role::TabList,
        input.lang.text("widget.cryptocurrency_etf.asset"),
        Some(SmolStr::new_static(input.asset.label())),
    );

    let right_group = ctx.mount_box(
        controls_bar,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(6.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let all_label = input.lang.text("widget.cryptocurrency_etf.all");
    let mut fund_options = Vec::with_capacity(input.available_funds.len() + 1);
    fund_options.push(SelectOption::new("all", all_label.clone()));
    for ticker in input.available_funds {
        fund_options.push(SelectOption::new(ticker.clone(), ticker.clone()));
    }
    let fund_selected = match input.fund {
        EtfFundSelection::All => Some(0),
        EtfFundSelection::Named(name) => input
            .available_funds
            .iter()
            .position(|ticker| ticker == name)
            .map(|idx| idx + 1)
            .or(Some(0)),
    };
    let fund_current_label = input.fund.localized_label(input.lang);
    let fund_w = if input.is_narrow { px(78.0) } else { px(88.0) };
    let fund_disabled = input.selectors_disabled || input.available_funds.is_empty();
    let q_toggle_fund = Rc::clone(input.actions);
    let wake_tf = input.dispatcher.clone();
    let q_select_fund = Rc::clone(input.actions);
    let wake_sf = input.dispatcher.clone();
    let (fund_trigger, fund_popup) = Select::new(fund_options, fund_selected)
        .size(ControlSize::Xs)
        .width(fund_w)
        .disabled(fund_disabled)
        .open(
            input.open_select == Some(OpenSelect::Fund) && !fund_disabled,
            input.prev_fund_anchor,
        )
        .mount_with(
            ctx,
            right_group,
            move || {
                q_toggle_fund.borrow_mut().push(UiAction::ToggleFundPopup);
                wake_tf.wake();
            },
            move |idx| {
                q_select_fund.borrow_mut().push(UiAction::SelectFund(idx));
                wake_sf.wake();
            },
        );
    ctx.set_a11y(
        fund_trigger,
        accesskit::Role::ComboBox,
        format_smolstr!(
            "{}: {fund_current_label}",
            input.lang.text("widget.cryptocurrency_etf.fund")
        ),
        Some(fund_current_label),
    );

    let window_options: Vec<SelectOption> = EtfWindow::ALL
        .iter()
        .map(|w| SelectOption::new(w.id(), w.localized_label(input.lang)))
        .collect();
    let window_selected = EtfWindow::ALL
        .iter()
        .position(|&w| w == input.window)
        .or(Some(0));
    let window_current_label = input.window.localized_label(input.lang);
    let window_w = if input.is_narrow { px(98.0) } else { px(108.0) };
    let q_toggle_win = Rc::clone(input.actions);
    let wake_tw = input.dispatcher.clone();
    let q_select_win = Rc::clone(input.actions);
    let wake_sw = input.dispatcher.clone();
    let (window_trigger, window_popup) = Select::new(window_options, window_selected)
        .size(ControlSize::Xs)
        .width(window_w)
        .disabled(input.selectors_disabled)
        .open(
            input.open_select == Some(OpenSelect::Window) && !input.selectors_disabled,
            input.prev_window_anchor,
        )
        .mount_with(
            ctx,
            right_group,
            move || {
                q_toggle_win.borrow_mut().push(UiAction::ToggleWindowPopup);
                wake_tw.wake();
            },
            move |idx| {
                q_select_win.borrow_mut().push(UiAction::SelectWindow(idx));
                wake_sw.wake();
            },
        );
    ctx.set_a11y(
        window_trigger,
        accesskit::Role::ComboBox,
        format_smolstr!(
            "{}: {window_current_label}",
            input.lang.text("widget.cryptocurrency_etf.time_window")
        ),
        Some(window_current_label),
    );

    clear_subtree_layout_cache(ctx, controls_bar);
    ControlsHandles {
        fund_trigger: Some(fund_trigger),
        window_trigger: Some(window_trigger),
        active_popup: fund_popup.or(window_popup),
    }
}

pub fn render_kpi_strip(
    ctx: &mut UiContext<'_>,
    kpi_strip: NodeId,
    kpi: Option<&EtfKpiSnapshot>,
    is_narrow: bool,
    lang: &LanguageState,
) {
    clear_children_and_layout_cache(ctx, kpi_strip);

    let Some(kpi) = kpi else {
        let _ = ctx
            .window
            .tree
            .set_layout_style(kpi_strip, Arc::new(LayoutStyle::default().display_none()));
        return;
    };

    let pad_x = if is_narrow { px(6.0) } else { px(8.0) };
    let _ = ctx.window.tree.set_layout_style(
        kpi_strip,
        Arc::new(
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(pad_x, px(6.0)))
                .gap(px(6.0), px(0.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
        ),
    );

    mount_kpi_tile(
        ctx,
        kpi_strip,
        lang.text("widget.cryptocurrency_etf.date"),
        kpi.date.clone(),
        ctx.theme.palette.text_primary,
        None,
        is_narrow,
    );

    let flow_col = flow_value_color(kpi.flow_numeric, &ctx.theme);
    mount_kpi_tile(
        ctx,
        kpi_strip,
        kpi.flow_caption.clone(),
        kpi.flow_value.clone(),
        flow_col,
        Some(flow_col),
        is_narrow,
    );

    if let Some(assets_text) = &kpi.net_assets_value {
        let line_col = net_assets_series_color(&ctx.theme);
        mount_kpi_tile(
            ctx,
            kpi_strip,
            lang.text("widget.cryptocurrency_etf.total_net_assets"),
            assets_text.clone(),
            ctx.theme.palette.text_primary,
            Some(line_col),
            is_narrow,
        );
    }

    clear_subtree_layout_cache(ctx, kpi_strip);
}

fn mount_kpi_tile(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    value: SmolStr,
    value_color: ui_core::color::Color,
    swatch_color: Option<ui_core::color::Color>,
    is_narrow: bool,
) {
    let tile_pad_x = if is_narrow { px(7.0) } else { px(10.0) };
    let tile = ContentBox::new()
        .layout(
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .padding(LogicalEdges::xy(tile_pad_x, px(6.0)))
                .gap(px(0.0), px(2.0))
                .overflow_hidden(),
        )
        .mount(ctx, parent);
    ctx.set_a11y(
        tile,
        accesskit::Role::Status,
        label.clone(),
        Some(value.clone()),
    );

    let header = ctx.mount_box(
        tile,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .min_width(px(0.0))
            .align_center()
            .gap(px(5.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    if let Some(swatch) = swatch_color {
        ctx.mount_box(
            header,
            LayoutStyle::default()
                .size(px(6.0), px(6.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(swatch)
                .with_radius(px(2.0)),
        );
    }
    let mut label_style = ctx
        .theme
        .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
    label_style.wrap = TextWrap::NoWrap;
    label_style.overflow = TextOverflow::Ellipsis;
    label_style.max_lines = Some(1);
    ctx.mount_text_styled(
        header,
        label,
        label_style,
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    );

    let mut value_style = TextStyle::default()
        .with_size(if is_narrow { px(13.0) } else { px(15.0) })
        .with_weight(600)
        .with_color(value_color)
        .with_tabular_nums(true)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    value_style.font_family = SmolStr::new_static("monospace");
    value_style.line_height = 1.2;
    ctx.mount_text_styled(
        tile,
        value,
        value_style,
        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
    );
}

pub fn render_empty_asset_body(ctx: &mut UiContext<'_>, shell: &BodyShell, lang: &LanguageState) {
    let _ = ctx.window.tree.set_layout_style(
        shell.kpi_strip,
        Arc::new(LayoutStyle::default().display_none()),
    );
    let _ = ctx.window.tree.set_layout_style(
        shell.chart_section,
        Arc::new(LayoutStyle::default().display_none()),
    );
    let _ = ctx.window.tree.set_layout_style(
        shell.empty_body_slot,
        Arc::new(
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(px(16.0))),
        ),
    );
    clear_children_and_layout_cache(ctx, shell.empty_body_slot);
    EmptyState::new(lang.text("error.cryptocurrency_etf.no_data"))
        .icon(Some(IconName::Info))
        .mount(ctx, shell.empty_body_slot);
    clear_subtree_layout_cache(ctx, shell.empty_body_slot);
}

pub fn apply_shell_theme(ctx: &mut UiContext<'_>, shell: &BodyShell, lang: &LanguageState) {
    let bg = body_surface_color(&ctx.theme);
    let divider = ctx.theme.palette.divider;
    let _ = ctx.window.tree.set_visual_style(
        shell.body_root,
        Arc::new(VisualStyle::default().with_background(bg)),
    );
    let divider_vis = Arc::new(VisualStyle::default().with_background(divider));
    let _ = ctx
        .window
        .tree
        .set_visual_style(shell.controls_divider, Arc::clone(&divider_vis));
    let _ = ctx
        .window
        .tree
        .set_visual_style(shell.left_divider, Arc::clone(&divider_vis));
    let _ = ctx
        .window
        .tree
        .set_visual_style(shell.right_divider, Arc::clone(&divider_vis));
    let _ = ctx
        .window
        .tree
        .set_visual_style(shell.x_divider, divider_vis);
    ctx.set_a11y(
        shell.plot_canvas_box,
        accesskit::Role::Canvas,
        lang.text("widget.cryptocurrency_etf.chart"),
        None,
    );
}

pub fn render_chart_full(
    ctx: &mut UiContext<'_>,
    shell: &BodyShell,
    built: &BuiltEtfChart,
    canvas_w: f32,
    canvas_h: f32,
    is_narrow: bool,
    lang: &LanguageState,
) {
    let _ = ctx.window.tree.set_layout_style(
        shell.empty_body_slot,
        Arc::new(LayoutStyle::default().display_none()),
    );
    let _ = ctx.window.tree.set_layout_style(
        shell.chart_section,
        Arc::new(
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::xy(
                    if is_narrow { px(6.0) } else { px(8.0) },
                    px(2.0),
                ))
                .overflow_hidden(),
        ),
    );

    let axis_w = if is_narrow {
        NARROW_AXIS_WIDTH_PX
    } else {
        LEFT_AXIS_WIDTH_PX
    };
    let _ = ctx.window.tree.set_layout_style(
        shell.left_axis_col,
        Arc::new(
            LayoutStyle::default()
                .width(px(axis_w))
                .height_percent(1.0)
                .relative()
                .flex_shrink(0.0)
                .overflow_hidden(),
        ),
    );

    if built.show_net_assets {
        let _ = ctx.window.tree.set_layout_style(
            shell.right_divider,
            Arc::new(
                LayoutStyle::default()
                    .width(px(1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
            ),
        );
        let _ = ctx.window.tree.set_layout_style(
            shell.right_axis_col,
            Arc::new(
                LayoutStyle::default()
                    .width(px(axis_w))
                    .height_percent(1.0)
                    .relative()
                    .flex_shrink(0.0)
                    .overflow_hidden(),
            ),
        );
    } else {
        let _ = ctx.window.tree.set_layout_style(
            shell.right_divider,
            Arc::new(LayoutStyle::default().display_none()),
        );
        let _ = ctx.window.tree.set_layout_style(
            shell.right_axis_col,
            Arc::new(LayoutStyle::default().display_none()),
        );
    }

    render_legend_strip(ctx, shell.legend_strip, built.show_net_assets, lang);

    ctx.window
        .charts
        .set(shell.chart_node, built.content.clone());
    ctx.window
        .tree
        .mark_dirty(shell.chart_node, DirtyFlags::PAINT);

    clear_children_and_layout_cache(ctx, shell.left_axis_col);
    mount_y_axis_labels(
        ctx,
        shell.left_axis_col,
        &built.left_ticks,
        axis_w,
        canvas_h,
        TextAlign::End,
    );

    clear_children_and_layout_cache(ctx, shell.right_axis_col);
    if built.show_net_assets {
        mount_y_axis_labels(
            ctx,
            shell.right_axis_col,
            &built.right_ticks,
            axis_w,
            canvas_h,
            TextAlign::Start,
        );
    }

    clear_children_and_layout_cache(ctx, shell.x_axis_row);
    let x_offset = axis_w + 1.0;
    let right_span = if built.show_net_assets {
        axis_w + 1.0
    } else {
        0.0
    };
    let total_w = x_offset + canvas_w + right_span;
    let mut prev_right = f32::NEG_INFINITY;
    for tick in &built.x_ticks {
        let max_left = (total_w - X_TICK_LABEL_WIDTH_PX - 2.0).max(x_offset);
        let left = (x_offset + tick.x - X_TICK_LABEL_WIDTH_PX * 0.5).clamp(x_offset, max_left);
        if left < prev_right + 6.0 {
            continue;
        }
        prev_right = left + X_TICK_LABEL_WIDTH_PX;
        let mut style = ctx
            .theme
            .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
        style.tabular_nums = true;
        style.align = TextAlign::Center;
        style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(
            shell.x_axis_row,
            tick.text.clone(),
            style,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(left), px(4.0))
                .width(px(X_TICK_LABEL_WIDTH_PX)),
        );
    }

    mount_tooltip_overlay(ctx, shell.tooltip_host, built, canvas_w, canvas_h);
    invalidate_ancestors_layout(ctx, shell.chart_section);
}

pub fn render_chart_hover_only(
    ctx: &mut UiContext<'_>,
    shell: &BodyShell,
    built: &BuiltEtfChart,
    canvas_w: f32,
    canvas_h: f32,
) {
    ctx.window
        .charts
        .set(shell.chart_node, built.content.clone());
    ctx.window
        .tree
        .mark_dirty(shell.chart_node, DirtyFlags::PAINT);
    mount_tooltip_overlay(ctx, shell.tooltip_host, built, canvas_w, canvas_h);
    ctx.window
        .tree
        .mark_dirty(shell.tooltip_host, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
    ctx.window.mark_scene_dirty();
}

fn mount_tooltip_overlay(
    ctx: &mut UiContext<'_>,
    tooltip_host: NodeId,
    built: &BuiltEtfChart,
    canvas_w: f32,
    canvas_h: f32,
) {
    clear_children_and_layout_cache(ctx, tooltip_host);
    if let Some(tip) = &built.tooltip {
        mount_clamped_tooltip(
            ctx,
            tooltip_host,
            PlotTooltipPlacement {
                container_w: canvas_w,
                container_h: canvas_h,
                anchor_x: tip.anchor_x,
                anchor_y: tip.anchor_y,
            },
            tip.title.clone(),
            &tip.lines,
        );
    }
}

fn render_legend_strip(
    ctx: &mut UiContext<'_>,
    legend_strip: NodeId,
    show_net_assets: bool,
    lang: &LanguageState,
) {
    clear_children_and_layout_cache(ctx, legend_strip);

    let left = ctx.mount_box(
        legend_strip,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(5.0), px(0.0))
            .min_width(px(0.0))
            .flex_shrink(1.0)
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.mount_box(
        left,
        LayoutStyle::default()
            .size(px(4.0), px(8.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(ctx.theme.market_color(true))
            .with_radius(px(1.0)),
    );
    ctx.mount_box(
        left,
        LayoutStyle::default()
            .size(px(4.0), px(8.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(ctx.theme.market_color(false))
            .with_radius(px(1.0)),
    );
    let mut axis_style = ctx
        .theme
        .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
    axis_style.wrap = TextWrap::NoWrap;
    axis_style.overflow = TextOverflow::Ellipsis;
    axis_style.max_lines = Some(1);
    ctx.mount_text_styled(
        left,
        lang.text("widget.cryptocurrency_etf.flow_axis"),
        axis_style.clone(),
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    );

    if show_net_assets {
        let right = ctx.mount_box(
            legend_strip,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(5.0), px(0.0))
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.mount_box(
            right,
            LayoutStyle::default()
                .size(px(10.0), px(2.5))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(net_assets_series_color(&ctx.theme))
                .with_radius(px(1.0)),
        );
        ctx.mount_text_styled(
            right,
            lang.text("widget.cryptocurrency_etf.net_assets_axis"),
            axis_style,
            LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
        );
    }
}

fn mount_y_axis_labels(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    ticks: &[AxisTickLabel],
    col_w: f32,
    canvas_h: f32,
    align: TextAlign,
) {
    let mut last_bottom = -100.0f32;
    let label_w = (col_w - 8.0).max(24.0);
    let label_h = 14.0f32;
    for tick in ticks {
        let top = (tick.y - label_h * 0.5).clamp(1.0, (canvas_h - label_h - 1.0).max(1.0));
        if top < last_bottom + 2.0 {
            continue;
        }
        last_bottom = top + label_h;
        let mut style = ctx
            .theme
            .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
        style.tabular_nums = true;
        style.align = align;
        style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(
            parent,
            tick.text.clone(),
            style,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(4.0), px(top))
                .width(px(label_w)),
        );
    }
}
