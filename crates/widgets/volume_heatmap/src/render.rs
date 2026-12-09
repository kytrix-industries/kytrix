use std::{cell::RefCell, rc::Rc, sync::Arc};

use market_participants_model::identifier::VenueId;
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    color::Color,
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    platform::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::{TextAlign, TextOverflow, TextWrap},
    tree::{DirtyFlags, NodeId, NodeKind},
};
use ui_kit::prelude::*;
use widget::services::LanguageState;

use crate::model::{HeatmapTile, PriceDirection, venue_display_name};

const NARROW_VIEWPORT_WIDTH_PX: f32 = 540.0;
const WIDE_SELECT_WIDTH_PX: f32 = 118.0;
const NARROW_SELECT_WIDTH_PX: f32 = 94.0;
const MIN_TREEMAP_SIDE_PX: f32 = 16.0;

#[derive(Clone, Debug)]
pub enum UiAction {
    ToggleVenueDropdown,
    SelectVenue(usize),
    ManualRefresh,
    HoverTile(Option<usize>),
    PointerMove(LogicalPoint),
    PointerLeave,
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

#[derive(Default)]
pub struct ToolbarHandles {
    pub venue_trigger: Option<NodeId>,
    pub active_popup: Option<(NodeId, PopupId)>,
    pub countdown_node: Option<NodeId>,
}

#[derive(Default)]
pub struct BodyHandles {
    pub treemap_root: Option<NodeId>,
    pub tooltip_layer: Option<NodeId>,
    pub tile_nodes: Vec<NodeId>,
    pub tile_rects: Vec<TreemapLayoutRect>,
    pub treemap_size: LogicalSize,
}

pub struct ToolbarRenderState<'a> {
    pub venues: &'a [VenueId],
    pub selected_venue: Option<VenueId>,
    pub dropdown_open: bool,
    pub awaiting_market: bool,
    pub refresh_disabled: bool,
    pub countdown_text: Option<&'a SmolStr>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub struct BodyRenderState<'a> {
    pub tiles: &'a [HeatmapTile],
    pub has_loaded_snapshot: bool,
    pub hovered: Option<usize>,
    pub pointer_world: Option<LogicalPoint>,
    pub treemap_size: LogicalSize,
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
    state: &ToolbarRenderState<'_>,
) {
    let prev_anchor = handles
        .venue_trigger
        .and_then(|node| ctx.window.tree.geometry(node))
        .map(|geom| geom.world_rect)
        .unwrap_or(LogicalRect::ZERO);

    close_active_popup(ctx, handles);
    clear_children_and_layout_cache(ctx, toolbar_slot);
    handles.venue_trigger = None;
    handles.countdown_node = None;

    let options: Vec<SelectOption> = state
        .venues
        .iter()
        .map(|venue| {
            SelectOption::new(
                SmolStr::new(venue.as_str()),
                venue_display_name(*venue, state.lang),
            )
        })
        .collect();
    let selected_idx = state
        .selected_venue
        .and_then(|venue| state.venues.iter().position(|v| *v == venue));
    let placeholder = state.lang.text("widget.volume_heatmap.choose_venue");
    let current_label = selected_idx
        .and_then(|idx| options.get(idx))
        .map(|opt| opt.label.clone())
        .unwrap_or_else(|| placeholder.clone());

    let select_width = if ctx.window.viewport.width.value() < NARROW_VIEWPORT_WIDTH_PX {
        NARROW_SELECT_WIDTH_PX
    } else {
        WIDE_SELECT_WIDTH_PX
    };
    let select_disabled = state.awaiting_market || state.venues.len() < 2;

    let q_toggle = Rc::clone(state.actions);
    let d_toggle = state.dispatcher.clone();
    let q_select = Rc::clone(state.actions);
    let d_select = state.dispatcher.clone();

    let (trigger, popup) = Select::new(options, selected_idx)
        .size(ControlSize::Xs)
        .width(px(select_width))
        .placeholder(placeholder)
        .disabled(select_disabled)
        .open(state.dropdown_open && !select_disabled, prev_anchor)
        .mount_with(
            ctx,
            toolbar_slot,
            move || {
                q_toggle.borrow_mut().push(UiAction::ToggleVenueDropdown);
                d_toggle.wake();
            },
            move |idx| {
                q_select.borrow_mut().push(UiAction::SelectVenue(idx));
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

    ctx.set_a11y(
        trigger,
        accesskit::Role::ComboBox,
        format_smolstr!(
            "{}: {current_label}",
            state.lang.text("common.market_participants")
        ),
        Some(current_label),
    );
    handles.venue_trigger = Some(trigger);
    handles.active_popup = popup;

    if let Some(countdown) = state.countdown_text
        && !countdown.is_empty()
    {
        let mut style = ctx
            .theme
            .text_style(TextRole::Numeric, ctx.theme.palette.text_muted);
        style.wrap = TextWrap::NoWrap;
        style.max_lines = Some(1);
        let node = ctx.mount_text_styled(
            toolbar_slot,
            countdown.clone(),
            style,
            LayoutStyle::default().flex_shrink(0.0),
        );
        ctx.set_a11y(
            node,
            accesskit::Role::Status,
            countdown.clone(),
            Some(countdown.clone()),
        );
        handles.countdown_node = Some(node);
    }

    let q_refresh = Rc::clone(state.actions);
    let d_refresh = state.dispatcher.clone();
    IconButton::new(
        IconName::Refresh,
        state.lang.text("widget.volume_heatmap.refresh_now"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .disabled(state.refresh_disabled)
    .mount_with(ctx, toolbar_slot, move || {
        q_refresh.borrow_mut().push(UiAction::ManualRefresh);
        d_refresh.wake();
    });

    clear_subtree_layout_cache(ctx, toolbar_slot);
}

pub fn update_countdown_text(
    ctx: &mut UiContext<'_>,
    handles: &ToolbarHandles,
    text: &SmolStr,
) -> bool {
    let Some(node) = handles.countdown_node else {
        return false;
    };
    if !ctx.window.tree.is_alive(node) {
        return false;
    }
    if ctx.window.texts.set_plain(node, text.clone()) {
        ctx.set_a11y(
            node,
            accesskit::Role::Status,
            text.clone(),
            Some(text.clone()),
        );
        ctx.window.layout.clear_cache(node);
        ctx.window
            .tree
            .mark_dirty(node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        ctx.window.mark_scene_dirty();
    }
    true
}

pub fn render_body(
    ctx: &mut UiContext<'_>,
    body_slot: NodeId,
    handles: &mut BodyHandles,
    state: &BodyRenderState<'_>,
) {
    clear_children_and_layout_cache(ctx, body_slot);
    handles.treemap_root = None;
    handles.tooltip_layer = None;
    handles.tile_nodes.clear();
    handles.tile_rects.clear();

    let surface_bg = blend_over(ctx.theme.palette.glass_panel, ctx.theme.palette.canvas);
    let container = ctx.mount_box(
        body_slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .relative()
            .overflow_hidden(),
        VisualStyle::default().with_background(surface_bg),
    );

    if state.tiles.is_empty() {
        if state.has_loaded_snapshot {
            let empty_wrap = ctx.mount_box(
                container,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center(),
                VisualStyle::default(),
            );
            EmptyState::new(state.lang.text("common.no_data"))
                .icon(Some(IconName::Grid))
                .mount(ctx, empty_wrap);
        }
        clear_subtree_layout_cache(ctx, body_slot);
        return;
    }

    let treemap_size = LogicalSize::new(
        px(state.treemap_size.width.value().max(MIN_TREEMAP_SIDE_PX)),
        px(state.treemap_size.height.value().max(MIN_TREEMAP_SIDE_PX)),
    );
    handles.treemap_size = treemap_size;

    let items: Vec<TreemapItem> = state
        .tiles
        .iter()
        .map(|tile| TreemapItem {
            id: tile.pair_label.clone(),
            title: tile.base_label.clone(),
            subtitle: tile.notional_label.clone(),
            weight: tile.notional_weight,
            tone: tile.direction.to_treemap_tone(),
        })
        .collect();

    let q_hover = Rc::clone(state.actions);
    let d_hover = state.dispatcher.clone();
    let on_hover: TreemapHoverCallback = Rc::new(RefCell::new(move |idx: Option<usize>| {
        q_hover.borrow_mut().push(UiAction::HoverTile(idx));
        d_hover.wake();
    }));

    let (treemap_root, rects) = TreemapView::new(&items, treemap_size)
        .hovered(state.hovered)
        .mount(ctx, container, Some(on_hover));

    let tile_nodes: Vec<NodeId> = ctx.window.tree.children(treemap_root).collect();
    let is_light = ctx.theme.config.appearance == Appearance::Light;
    for (&tile_node, layout_rect) in tile_nodes.iter().zip(&rects) {
        let tile = &state.tiles[layout_rect.index];
        ctx.set_a11y(
            tile_node,
            accesskit::Role::Button,
            format_smolstr!(
                "{} {} {}",
                tile.pair_label,
                tile.notional_label,
                tile.change_pct_label
            ),
            None,
        );
        refine_tile_texts(ctx, tile_node, layout_rect.rect, tile.direction, is_light);
    }

    let q_move_t = Rc::clone(state.actions);
    let d_move_t = state.dispatcher.clone();
    ctx.window
        .interaction
        .on_event(treemap_root, EventPhase::Target, move |ev| match ev.event {
            RoutedEvent::PointerMove { position, .. } => {
                q_move_t.borrow_mut().push(UiAction::PointerMove(position));
                d_move_t.wake();
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                q_move_t.borrow_mut().push(UiAction::PointerLeave);
                d_move_t.wake();
                Propagation::Continue
            }
            _ => Propagation::Continue,
        });

    let q_move_b = Rc::clone(state.actions);
    let d_move_b = state.dispatcher.clone();
    ctx.window
        .interaction
        .on_event(treemap_root, EventPhase::Bubble, move |ev| match ev.event {
            RoutedEvent::PointerMove { position, .. } => {
                q_move_b.borrow_mut().push(UiAction::PointerMove(position));
                d_move_b.wake();
                Propagation::Continue
            }
            _ => Propagation::Continue,
        });

    let tooltip_layer = ctx.mount_box(
        container,
        LayoutStyle::default().absolute().inset_all(px(0.0)),
        VisualStyle::default(),
    );
    if let Ok(rare) = ctx.window.tree.rare_mut(tooltip_layer) {
        rare.pointer_transparent = true;
        rare.z_index = 110;
    }

    handles.treemap_root = Some(treemap_root);
    handles.tooltip_layer = Some(tooltip_layer);
    handles.tile_nodes = tile_nodes;
    handles.tile_rects = rects;

    if let Some(hovered_idx) = state.hovered {
        mount_tooltip_for_tile(
            ctx,
            handles,
            state.tiles,
            hovered_idx,
            state.pointer_world,
            state.lang,
        );
    }

    clear_subtree_layout_cache(ctx, body_slot);
}

pub fn update_hover_in_place(
    ctx: &mut UiContext<'_>,
    handles: &BodyHandles,
    tiles: &[HeatmapTile],
    prev_hovered: Option<usize>,
    next_hovered: Option<usize>,
    pointer_world: Option<LogicalPoint>,
    lang: &LanguageState,
) {
    if prev_hovered != next_hovered {
        if let Some(idx) = prev_hovered {
            apply_tile_hover_style(ctx, handles, tiles, idx, false);
        }
        if let Some(idx) = next_hovered {
            apply_tile_hover_style(ctx, handles, tiles, idx, true);
        }
    }

    if let Some(tooltip_layer) = handles.tooltip_layer
        && ctx.window.tree.is_alive(tooltip_layer)
    {
        clear_children_and_layout_cache(ctx, tooltip_layer);
        if let Some(idx) = next_hovered {
            mount_tooltip_for_tile(ctx, handles, tiles, idx, pointer_world, lang);
            clear_subtree_layout_cache(ctx, tooltip_layer);
        }
    }
    ctx.window.mark_scene_dirty();
}

fn apply_tile_hover_style(
    ctx: &mut UiContext<'_>,
    handles: &BodyHandles,
    tiles: &[HeatmapTile],
    tile_index: usize,
    is_hovered: bool,
) {
    let Some(pos) = handles
        .tile_rects
        .iter()
        .position(|layout_rect| layout_rect.index == tile_index)
    else {
        return;
    };
    let Some(&tile_node) = handles.tile_nodes.get(pos) else {
        return;
    };
    let Some(tile) = tiles.get(tile_index) else {
        return;
    };
    if !ctx.window.tree.is_alive(tile_node) {
        return;
    }

    let r = handles.tile_rects[pos].rect;
    let palette = &ctx.theme.palette;
    let bg = match tile.direction {
        PriceDirection::Up => palette
            .market_up
            .with_opacity(if is_hovered { 0.88 } else { 0.72 }),
        PriceDirection::Down => {
            palette
                .market_down
                .with_opacity(if is_hovered { 0.88 } else { 0.72 })
        }
        PriceDirection::Flat => {
            if is_hovered {
                palette.glass_raised
            } else {
                palette.sunken
            }
        }
    };
    let radius = px((r.size.width.value().min(r.size.height.value()) * 0.2).min(4.0));
    let visual = VisualStyle::default()
        .with_background(bg)
        .with_border(
            px(if is_hovered { 1.5 } else { 1.0 }),
            if is_hovered {
                palette.text_primary
            } else {
                palette.divider
            },
        )
        .with_radius(radius);
    let _ = ctx
        .window
        .tree
        .set_visual_style(tile_node, Arc::new(visual));
}

fn mount_tooltip_for_tile(
    ctx: &mut UiContext<'_>,
    handles: &BodyHandles,
    tiles: &[HeatmapTile],
    tile_index: usize,
    pointer_world: Option<LogicalPoint>,
    lang: &LanguageState,
) {
    let Some(tooltip_layer) = handles.tooltip_layer else {
        return;
    };
    let Some(tile) = tiles.get(tile_index) else {
        return;
    };
    let Some(layout_rect) = handles
        .tile_rects
        .iter()
        .find(|entry| entry.index == tile_index)
    else {
        return;
    };

    let container_w = handles.treemap_size.width.value();
    let container_h = handles.treemap_size.height.value();

    let (anchor_x, anchor_y) = match (
        pointer_world,
        handles
            .treemap_root
            .and_then(|root| ctx.window.tree.geometry(root)),
    ) {
        (Some(world), Some(geom)) => (
            (world.x.value() - geom.world_rect.origin.x.value()).clamp(0.0, container_w),
            (world.y.value() - geom.world_rect.origin.y.value()).clamp(0.0, container_h),
        ),
        _ => (
            layout_rect.rect.origin.x.value() + layout_rect.rect.size.width.value() * 0.5,
            layout_rect.rect.origin.y.value() + layout_rect.rect.size.height.value() * 0.5,
        ),
    };

    let palette = &ctx.theme.palette;
    let change_color = match tile.direction {
        PriceDirection::Up => palette.market_up,
        PriceDirection::Down => palette.market_down,
        PriceDirection::Flat => palette.text_primary,
    };

    let lines = [
        PlotTooltipLine {
            label: lang.text("common.price"),
            value: format_smolstr!("{} {}", tile.price_label, tile.quote_label),
            color: palette.text_primary,
        },
        PlotTooltipLine {
            label: lang.text("widget.watch_list.change_percent_24h"),
            value: tile.change_pct_label.clone(),
            color: change_color,
        },
        PlotTooltipLine {
            label: lang.text("widget.perpetual_statistics.volume"),
            value: format_smolstr!("{} {}", tile.notional_label, tile.quote_label),
            color: palette.text_primary,
        },
    ];

    let card = mount_clamped_tooltip(
        ctx,
        tooltip_layer,
        PlotTooltipPlacement {
            container_w,
            container_h,
            anchor_x,
            anchor_y,
        },
        tile.pair_label.clone(),
        &lines,
    );
    ctx.set_a11y(
        card,
        accesskit::Role::Tooltip,
        tile.pair_label.clone(),
        Some(format_smolstr!(
            "{} {} {}",
            tile.price_label,
            tile.change_pct_label,
            tile.notional_label
        )),
    );
}

fn refine_tile_texts(
    ctx: &mut UiContext<'_>,
    tile_node: NodeId,
    rect: LogicalRect,
    direction: PriceDirection,
    is_light: bool,
) {
    let text_nodes: Vec<NodeId> = ctx.window.tree.children(tile_node).collect();
    if text_nodes.is_empty() {
        return;
    }

    let tile_w = rect.size.width.value();
    let tile_h = rect.size.height.value();
    let max_text_w = (tile_w - 6.0).max(1.0);
    let hide_all = tile_w < 34.0 || tile_h < 22.0;
    let hide_sub = tile_w < 44.0 || tile_h < 36.0;

    for (idx, &text_node) in text_nodes.iter().enumerate() {
        let should_hide = hide_all || (idx > 0 && hide_sub);
        if should_hide {
            let _ = ctx
                .window
                .tree
                .set_layout_style(text_node, Arc::new(LayoutStyle::default().display_none()));
            continue;
        }
        let layout = LayoutStyle::default()
            .max_size(px(max_text_w), px(tile_h))
            .min_width(px(0.0));
        let _ = ctx
            .window
            .tree
            .set_layout_style(text_node, Arc::new(layout));

        if let Some(content) = ctx.window.texts.get_mut(text_node)
            && let Some(style) = content.style_override.as_mut()
        {
            style.wrap = TextWrap::NoWrap;
            style.overflow = TextOverflow::Ellipsis;
            style.max_lines = Some(1);
            style.align = TextAlign::Center;
            if is_light && !matches!(direction, PriceDirection::Flat) {
                let base_fg = Color::hex(0xF7F9FC);
                style.color = if idx == 0 {
                    base_fg
                } else {
                    base_fg.with_opacity(0.88)
                };
            }
        }
    }
}
