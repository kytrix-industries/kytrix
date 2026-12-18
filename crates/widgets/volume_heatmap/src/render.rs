use std::{cell::RefCell, rc::Rc};

use i18n::locale::Locale;
use market_model::venue::VenueId;
use smallvec::SmallVec;
use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{ButtonTone, IconButton, IconButtonHandle},
        overlay::{HoverCard, PersistentHoverCardHandle},
        select::{MultiSelect, MultiSelectHandle, SelectOption, SelectTone},
    },
    finance::treemap::{TreemapHoverCallback, TreemapItem, TreemapPool},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::{EmptyState, Separator},
    },
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::{header::PaneHeaderSlots, services::LanguageState};

use crate::model::{
    HeatmapTile, MAX_TILE_LIMIT, VenueVolumeBreakdown, venue_brand_icon, venue_display_name,
};

const NARROW_HEADER_WIDTH_PX: f32 = 460.0;
const WIDE_SELECT_WIDTH_PX: f32 = 132.0;
const NARROW_SELECT_WIDTH_PX: f32 = 96.0;
const SELECT_POPUP_MIN_WIDTH_PX: f32 = 164.0;
const COUNTDOWN_BOX_WIDTH_PX: f32 = 44.0;
const HOVER_CARD_WIDTH_PX: f32 = 236.0;
const HOVER_HEADER_HEIGHT_PX: f32 = 20.0;
const HOVER_TOTAL_WIDTH_PX: f32 = 64.0;
const HOVER_VENUE_HEADER_HEIGHT_PX: f32 = 18.0;
const HOVER_QUOTE_ROW_HEIGHT_PX: f32 = 16.0;
const HOVER_QUOTE_LABEL_WIDTH_PX: f32 = 40.0;
const HOVER_SECTION_GAP_PX: f32 = 2.0;
const HOVER_SECTION_HEIGHT_PX: f32 = 1.0
    + HOVER_SECTION_GAP_PX
    + HOVER_VENUE_HEADER_HEIGHT_PX
    + HOVER_SECTION_GAP_PX
    + HOVER_QUOTE_ROW_HEIGHT_PX
    + HOVER_SECTION_GAP_PX
    + HOVER_QUOTE_ROW_HEIGHT_PX;
const MAX_CARD_VENUES: usize = VenueId::ALL.len();

#[derive(Clone, Debug)]
pub enum UiAction {
    SelectVenues(Vec<usize>),
    ManualRefresh,
    HoverTile(Option<usize>),
    PointerMove(LogicalPoint),
    PointerLeave,
    BodyGeometryChanged(LogicalRect),
    HeaderWidthChanged(f32),
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

pub struct ToolbarHandles {
    pub venue_select: MultiSelectHandle,
    pub countdown_box: NodeId,
    pub countdown_node: NodeId,
    pub refresh_btn: IconButtonHandle,
    pub countdown_visible: bool,
    pub last_countdown_text: SmolStr,
    pub select_width: f32,
    pub cached_venues: Vec<VenueId>,
    pub cached_locale: Locale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyStateKind {
    Hidden,
    SelectMarkets,
    NoData,
}

pub struct BodyHandles {
    pub container: NodeId,
    pub treemap_pool: TreemapPool,
    pub empty_wrap: NodeId,
    pub empty_title_node: NodeId,
    pub empty_kind: EmptyStateKind,
    pub treemap_visible: bool,
    pub treemap_items: Vec<TreemapItem>,
    pub cached_locale: Locale,
}

#[derive(Clone, Copy)]
struct QuoteRowNodes {
    label_node: NodeId,
    value_node: NodeId,
    empty_icon_node: NodeId,
}

struct VenueSectionNodes {
    root: NodeId,
    sep: NodeId,
    venue_icon: NodeId,
    venue_name: NodeId,
    usdt: QuoteRowNodes,
    usdc: QuoteRowNodes,
    visible: bool,
    venue_id: Option<VenueId>,
    usdt_text: Option<SmolStr>,
    usdc_text: Option<SmolStr>,
    usdt_empty: Option<bool>,
    usdc_empty: Option<bool>,
}

pub struct HeatmapHoverCard {
    handle: PersistentHoverCardHandle,
    base_node: NodeId,
    total_node: NodeId,
    sections: [VenueSectionNodes; MAX_CARD_VENUES],
    active_section_count: usize,
    last_base: Option<SmolStr>,
    last_total: Option<SmolStr>,
    last_venues: SmallVec<[VenueVolumeBreakdown; 5]>,
}

pub struct ToolbarSyncState<'a> {
    pub venues: &'a [VenueId],
    pub selected_venues: &'a [VenueId],
    pub awaiting_market: bool,
    pub refresh_disabled: bool,
    pub header_width: f32,
    pub countdown_text: Option<&'a SmolStr>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub struct BodySyncState<'a> {
    pub tiles: &'a [HeatmapTile],
    pub awaiting_market: bool,
    pub selected_empty: bool,
    pub has_loaded_snapshot: bool,
    pub hovered: Option<usize>,
    pub body_size: Option<LogicalSize>,
    pub lang: &'a LanguageState,
}

pub fn clear_children_and_layout_cache(ctx: &mut UiContext<'_>, parent: NodeId) {
    ctx.clear_children(parent);
    let root = ctx.root();
    ctx.window.mark_layout_dirty(root);
}

fn select_width_for_header(header_width: f32) -> f32 {
    if header_width > 0.0 && header_width < NARROW_HEADER_WIDTH_PX {
        NARROW_SELECT_WIDTH_PX
    } else {
        WIDE_SELECT_WIDTH_PX
    }
}

fn build_venue_options(venues: &[VenueId], lang: &LanguageState) -> Vec<SelectOption> {
    venues
        .iter()
        .map(|&venue| {
            SelectOption::new(
                SmolStr::new(venue.as_str()),
                venue_display_name(venue, lang),
            )
            .icon(venue_brand_icon(venue))
        })
        .collect()
}

fn selected_indices_for(venues: &[VenueId], selected: &[VenueId]) -> Vec<usize> {
    let mut out = Vec::with_capacity(selected.len());
    for (idx, venue) in venues.iter().enumerate() {
        if selected.contains(venue) {
            out.push(idx);
        }
    }
    out
}

fn countdown_box_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .width(px(COUNTDOWN_BOX_WIDTH_PX))
            .flex_shrink(0.0)
            .align_center()
            .justify_end()
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

pub fn mount_toolbar(
    ctx: &mut UiContext<'_>,
    header_slots: PaneHeaderSlots,
    state: &ToolbarSyncState<'_>,
) -> ToolbarHandles {
    clear_children_and_layout_cache(ctx, header_slots.leading);
    clear_children_and_layout_cache(ctx, header_slots.trailing);

    let options = build_venue_options(state.venues, state.lang);
    let selected_indices = selected_indices_for(state.venues, state.selected_venues);
    let select_width = select_width_for_header(state.header_width);
    let placeholder = state.lang.text("widget.volume_heatmap.choose_venue");

    let q_select = Rc::clone(state.actions);
    let d_select = state.dispatcher.clone();
    let venue_select = MultiSelect::new(options, selected_indices)
        .size(ControlSize::Xs)
        .tone(SelectTone::Ghost)
        .width(px(select_width))
        .popup_min_width(px(SELECT_POPUP_MIN_WIDTH_PX))
        .clearable(false)
        .placeholder(placeholder)
        .disabled(state.awaiting_market)
        .mount_with(ctx, header_slots.leading, move |indices| {
            q_select
                .borrow_mut()
                .push(UiAction::SelectVenues(indices.to_vec()));
            d_select.wake();
        });

    let countdown_visible = state.countdown_text.is_some_and(|t| !t.is_empty());
    let initial_countdown = state
        .countdown_text
        .cloned()
        .unwrap_or_else(|| SmolStr::new_static(""));
    let countdown_box = ctx.mount_box(
        header_slots.trailing,
        countdown_box_layout(countdown_visible),
        VisualStyle::default(),
    );
    let mut countdown_ts = ctx
        .theme
        .text_style(TextRole::Numeric, ctx.theme.palette.text_muted);
    countdown_ts.align = TextAlign::End;
    countdown_ts.wrap = TextWrap::NoWrap;
    countdown_ts.max_lines = Some(1);
    let countdown_node = ctx.mount_text_styled(
        countdown_box,
        initial_countdown.clone(),
        countdown_ts,
        LayoutStyle::default().width_percent(1.0),
    );
    ctx.set_a11y(
        countdown_box,
        accesskit::Role::Status,
        initial_countdown.clone(),
        (!initial_countdown.is_empty()).then_some(initial_countdown.clone()),
    );

    let q_refresh = Rc::clone(state.actions);
    let d_refresh = state.dispatcher.clone();
    let refresh_btn = IconButton::new(
        IconName::Refresh,
        state.lang.text("widget.volume_heatmap.refresh_now"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .disabled(state.refresh_disabled)
    .mount_with(ctx, header_slots.trailing, move || {
        q_refresh.borrow_mut().push(UiAction::ManualRefresh);
        d_refresh.wake();
    });

    ToolbarHandles {
        venue_select,
        countdown_box,
        countdown_node,
        refresh_btn,
        countdown_visible,
        last_countdown_text: initial_countdown,
        select_width,
        cached_venues: state.venues.to_vec(),
        cached_locale: state.lang.current(),
    }
}

pub fn sync_toolbar(
    ctx: &mut UiContext<'_>,
    handles: &mut ToolbarHandles,
    state: &ToolbarSyncState<'_>,
) {
    let locale = state.lang.current();
    let expected_indices = selected_indices_for(state.venues, state.selected_venues);
    if handles.cached_venues != state.venues || handles.cached_locale != locale {
        let options = build_venue_options(state.venues, state.lang);
        handles
            .venue_select
            .set_options(ctx.window, options, expected_indices, &ctx.theme);
        handles.cached_venues.clear();
        handles.cached_venues.extend_from_slice(state.venues);
        handles.cached_locale = locale;
    } else if handles.venue_select.selected() != expected_indices {
        handles
            .venue_select
            .set_selected(ctx.window, expected_indices, &ctx.theme);
    }

    handles
        .venue_select
        .set_disabled(ctx.window, state.awaiting_market, &ctx.theme);

    let want_width = select_width_for_header(state.header_width);
    if (handles.select_width - want_width).abs() > 0.5
        && let Some(mut layout) = ctx.window.layout_style(handles.venue_select.root())
    {
        layout = layout.width(px(want_width));
        let _ = ctx
            .window
            .set_layout_style(handles.venue_select.root(), layout);
        handles.select_width = want_width;
    }

    handles
        .refresh_btn
        .set_disabled(ctx.window, state.refresh_disabled, &ctx.theme);

    sync_countdown(ctx.window, handles, state.countdown_text);
}

pub fn update_countdown_text(
    window: &mut Window,
    handles: &mut ToolbarHandles,
    text: &SmolStr,
) -> bool {
    if !window.is_alive(handles.countdown_box) || !window.is_alive(handles.countdown_node) {
        return false;
    }
    sync_countdown(window, handles, Some(text));
    true
}

fn sync_countdown(window: &mut Window, handles: &mut ToolbarHandles, text: Option<&SmolStr>) {
    let want_visible = text.is_some_and(|t| !t.is_empty());
    if !want_visible {
        if handles.countdown_visible {
            handles.countdown_visible = false;
            let _ = window.set_layout_style(handles.countdown_box, countdown_box_layout(false));
            window.set_text_paint_only(handles.countdown_node, "");
            window.set_a11y_label(handles.countdown_box, "");
            window.set_a11y_value(handles.countdown_box, None);
            handles.last_countdown_text = SmolStr::new_static("");
        }
        return;
    }

    let next = text.expect("non-empty countdown");
    if !handles.countdown_visible {
        handles.countdown_visible = true;
        let _ = window.set_layout_style(handles.countdown_box, countdown_box_layout(true));
    }
    if &handles.last_countdown_text != next {
        handles.last_countdown_text = next.clone();
        window.set_text_paint_only(handles.countdown_node, next.clone());
        window.set_a11y_label(handles.countdown_box, next.clone());
        window.set_a11y_value(handles.countdown_box, Some(next.clone()));
    }
}

fn mount_empty_state_content(
    ctx: &mut UiContext<'_>,
    empty_wrap: NodeId,
    title: SmolStr,
) -> NodeId {
    ctx.clear_children(empty_wrap);
    let empty_root = EmptyState::new(title)
        .icon(Some(IconName::Grid))
        .mount(ctx, empty_wrap);
    ctx.window
        .children(empty_root)
        .into_iter()
        .last()
        .expect("empty state title node")
}

pub fn mount_body(
    ctx: &mut UiContext<'_>,
    body_slot: NodeId,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) -> BodyHandles {
    clear_children_and_layout_cache(ctx, body_slot);

    let container = ctx.mount_box(
        body_slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .relative()
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let q_hover = Rc::clone(actions);
    let d_hover = dispatcher.clone();
    let on_hover: TreemapHoverCallback = Rc::new(RefCell::new(move |idx: Option<usize>| {
        q_hover.borrow_mut().push(UiAction::HoverTile(idx));
        d_hover.wake();
    }));

    let mut treemap_pool = TreemapPool::mount(ctx, container, Some(on_hover));
    treemap_pool.set_visible(ctx.window, false);
    let treemap_root = treemap_pool.root();

    let q_move_t = Rc::clone(actions);
    let d_move_t = dispatcher.clone();
    ctx.window
        .on_event(treemap_root, EventPhase::Target, move |ev, _| {
            match ev.event {
                RoutedEvent::PointerMove { position, .. } => {
                    q_move_t.borrow_mut().push(UiAction::PointerMove(position));
                    d_move_t.wake();
                }
                RoutedEvent::PointerLeave => {
                    q_move_t.borrow_mut().push(UiAction::PointerLeave);
                    d_move_t.wake();
                }
                _ => {}
            }
            Propagation::Continue
        });

    let q_move_b = Rc::clone(actions);
    let d_move_b = dispatcher.clone();
    ctx.window
        .on_event(treemap_root, EventPhase::Bubble, move |ev, _| {
            if let RoutedEvent::PointerMove { position, .. } = ev.event {
                q_move_b.borrow_mut().push(UiAction::PointerMove(position));
                d_move_b.wake();
            }
            Propagation::Continue
        });

    let empty_wrap = ctx.mount_box(
        container,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let empty_title_node = mount_empty_state_content(
        ctx,
        empty_wrap,
        lang.text("widget.volume_heatmap.select_markets_prompt"),
    );

    BodyHandles {
        container,
        treemap_pool,
        empty_wrap,
        empty_title_node,
        empty_kind: EmptyStateKind::Hidden,
        treemap_visible: false,
        treemap_items: Vec::new(),
        cached_locale: lang.current(),
    }
}

pub fn refresh_body_theme_or_locale(
    ctx: &mut UiContext<'_>,
    handles: &mut BodyHandles,
    lang: &LanguageState,
) {
    let title = match handles.empty_kind {
        EmptyStateKind::SelectMarkets | EmptyStateKind::Hidden => {
            lang.text("widget.volume_heatmap.select_markets_prompt")
        }
        EmptyStateKind::NoData => lang.text("common.no_data"),
    };
    handles.empty_title_node = mount_empty_state_content(ctx, handles.empty_wrap, title);
    handles.cached_locale = lang.current();
}

pub fn sync_body(ctx: &mut UiContext<'_>, handles: &mut BodyHandles, state: &BodySyncState<'_>) {
    let desired_empty = if state.awaiting_market {
        EmptyStateKind::Hidden
    } else if state.selected_empty {
        EmptyStateKind::SelectMarkets
    } else if state.tiles.is_empty() && state.has_loaded_snapshot {
        EmptyStateKind::NoData
    } else {
        EmptyStateKind::Hidden
    };

    let show_treemap = !state.awaiting_market && !state.selected_empty && !state.tiles.is_empty();

    if handles.treemap_visible != show_treemap {
        handles.treemap_visible = show_treemap;
        handles.treemap_pool.set_visible(ctx.window, show_treemap);
    }

    let locale_changed = handles.cached_locale != state.lang.current();
    if handles.empty_kind != desired_empty
        || (locale_changed && desired_empty != EmptyStateKind::Hidden)
    {
        if desired_empty == EmptyStateKind::Hidden {
            ctx.set_layout_style(handles.empty_wrap, LayoutStyle::default().display_none());
        } else {
            if handles.empty_kind == EmptyStateKind::Hidden {
                ctx.set_layout_style(
                    handles.empty_wrap,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center(),
                );
            }
            let title = match desired_empty {
                EmptyStateKind::SelectMarkets => state
                    .lang
                    .text("widget.volume_heatmap.select_markets_prompt"),
                EmptyStateKind::NoData => state.lang.text("common.no_data"),
                EmptyStateKind::Hidden => SmolStr::new_static(""),
            };
            ctx.set_text(handles.empty_title_node, title);
        }
        handles.empty_kind = desired_empty;
        handles.cached_locale = state.lang.current();
    }

    if show_treemap {
        let Some(body_size) = state
            .body_size
            .filter(|s| s.is_finite() && s.width.0 > 1.0 && s.height.0 > 1.0)
        else {
            return;
        };
        handles.treemap_items.clear();
        handles
            .treemap_items
            .extend(state.tiles.iter().map(|tile| TreemapItem {
                id: tile.base_label.clone(),
                title: tile.base_label.clone(),
                subtitle: tile.notional_label.clone(),
                weight: tile.notional_weight,
                tone: tile.direction.to_treemap_tone(),
            }));
        handles.treemap_pool.sync(
            ctx,
            &handles.treemap_items,
            body_size,
            MAX_TILE_LIMIT,
            state.hovered,
        );
    } else if !handles.treemap_items.is_empty() {
        handles.treemap_items.clear();
        handles.treemap_pool.sync(
            ctx,
            &handles.treemap_items,
            LogicalSize::ZERO,
            MAX_TILE_LIMIT,
            None,
        );
    }
}

pub fn update_hover_in_place(
    ctx: &mut UiContext<'_>,
    handles: &mut BodyHandles,
    hover_card: &mut HeatmapHoverCard,
    tiles: &[HeatmapTile],
    next_hovered: Option<usize>,
    pointer_world: Option<LogicalPoint>,
    lang: &LanguageState,
) {
    handles
        .treemap_pool
        .set_hovered(ctx.window, &ctx.theme, &handles.treemap_items, next_hovered);

    let Some(idx) = next_hovered else {
        hover_card.hide(ctx.window, &ctx.theme);
        return;
    };
    let Some(tile) = tiles.get(idx) else {
        hover_card.hide(ctx.window, &ctx.theme);
        return;
    };
    let Some(fitted) = handles
        .treemap_pool
        .fitted()
        .iter()
        .find(|ft| ft.index == idx)
    else {
        hover_card.hide(ctx.window, &ctx.theme);
        return;
    };

    let point = pointer_world.unwrap_or_else(|| {
        let root_origin = ctx
            .window
            .node_geometry(handles.treemap_pool.root())
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        LogicalPoint::new(
            px(root_origin.x.0 + fitted.rect.origin.x.0 + fitted.rect.size.width.0 * 0.5),
            px(root_origin.y.0 + fitted.rect.origin.y.0 + fitted.rect.size.height.0 * 0.5),
        )
    });
    hover_card.show(ctx, tile, point, lang);
}

fn hover_text_style(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

fn section_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_shrink(0.0)
            .gap(px(0.0), px(HOVER_SECTION_GAP_PX))
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

fn mount_quote_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    quote_label: &'static str,
) -> QuoteRowNodes {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(HOVER_QUOTE_ROW_HEIGHT_PX))
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(row, true);
    ctx.set_a11y_hidden(row, true);

    let label_node = ctx.mount_text_styled(
        row,
        SmolStr::new_static(quote_label),
        hover_text_style(&ctx.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        LayoutStyle::default()
            .width(px(HOVER_QUOTE_LABEL_WIDTH_PX))
            .flex_shrink(0.0)
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(label_node, true);
    ctx.set_a11y_hidden(label_node, true);

    let cell = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .height(px(HOVER_QUOTE_ROW_HEIGHT_PX))
            .relative()
            .align_center()
            .justify_end()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(cell, true);
    ctx.set_a11y_hidden(cell, true);

    let value_node = ctx.mount_text_styled(
        cell,
        SmolStr::new_static(""),
        hover_text_style(
            &ctx.theme,
            TextRole::Numeric,
            p.text_primary,
            TextAlign::End,
        ),
        LayoutStyle::default().width_percent(1.0).overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(value_node, true);
    ctx.set_a11y_hidden(value_node, true);

    let empty_icon_node = Icon::new(IconName::Empty)
        .icon_size(IconSize::Xs)
        .color(p.text_dim)
        .mount(ctx, cell);
    let icon_sz = IconSize::Xs.px();
    let top_inset = ((HOVER_QUOTE_ROW_HEIGHT_PX - icon_sz.0) * 0.5).max(0.0);
    ctx.set_layout_style(
        empty_icon_node,
        LayoutStyle::default()
            .absolute()
            .inset_right_top(px(0.0), px(top_inset))
            .size(icon_sz, icon_sz),
    );
    ctx.set_visual_style(empty_icon_node, VisualStyle::default().with_opacity(0.0));
    ctx.window.set_pointer_transparent(empty_icon_node, true);
    ctx.set_a11y_hidden(empty_icon_node, true);

    QuoteRowNodes {
        label_node,
        value_node,
        empty_icon_node,
    }
}

fn mount_venue_section(ctx: &mut UiContext<'_>, parent: NodeId) -> VenueSectionNodes {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;

    let root = ctx.mount_box(parent, section_layout(false), VisualStyle::default());
    ctx.window.set_pointer_transparent(root, true);
    ctx.set_a11y_hidden(root, true);

    let sep = Separator::horizontal().mount(ctx, root);
    ctx.window.set_pointer_transparent(sep, true);
    ctx.set_a11y_hidden(sep, true);

    let venue_header = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(HOVER_VENUE_HEADER_HEIGHT_PX))
            .flex_shrink(0.0)
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(venue_header, true);
    ctx.set_a11y_hidden(venue_header, true);

    let venue_icon = Icon::new(IconName::BrandBinance)
        .icon_size(IconSize::Xs)
        .color(p.text_secondary)
        .mount(ctx, venue_header);
    ctx.window.set_pointer_transparent(venue_icon, true);
    ctx.set_a11y_hidden(venue_icon, true);

    let venue_name = ctx.mount_text_styled(
        venue_header,
        SmolStr::new_static(""),
        hover_text_style(
            &ctx.theme,
            TextRole::CompactLabel,
            p.text_secondary,
            TextAlign::Start,
        ),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(venue_name, true);
    ctx.set_a11y_hidden(venue_name, true);

    let usdt = mount_quote_row(ctx, root, "USDT");
    let usdc = mount_quote_row(ctx, root, "USDC");

    VenueSectionNodes {
        root,
        sep,
        venue_icon,
        venue_name,
        usdt,
        usdc,
        visible: false,
        venue_id: None,
        usdt_text: None,
        usdc_text: None,
        usdt_empty: None,
        usdc_empty: None,
    }
}

fn sync_quote_row(
    window: &mut Window,
    nodes: QuoteRowNodes,
    label: Option<&SmolStr>,
    cached_text: &mut Option<SmolStr>,
    cached_empty: &mut Option<bool>,
) {
    match label {
        Some(text) => {
            if cached_text.as_ref() != Some(text) {
                window.set_text_paint_only(nodes.value_node, text.clone());
                *cached_text = Some(text.clone());
            }
            if *cached_empty != Some(false) {
                let _ = window
                    .set_visual_style(nodes.value_node, VisualStyle::default().with_opacity(1.0));
                let _ = window.set_visual_style(
                    nodes.empty_icon_node,
                    VisualStyle::default().with_opacity(0.0),
                );
                *cached_empty = Some(false);
            }
        }
        None => {
            if cached_text.is_some() {
                window.set_text_paint_only(nodes.value_node, "");
                *cached_text = None;
            }
            if *cached_empty != Some(true) {
                let _ = window
                    .set_visual_style(nodes.value_node, VisualStyle::default().with_opacity(0.0));
                let _ = window.set_visual_style(
                    nodes.empty_icon_node,
                    VisualStyle::default().with_opacity(1.0),
                );
                *cached_empty = Some(true);
            }
        }
    }
}

impl HeatmapHoverCard {
    pub fn mount(ctx: &mut UiContext<'_>) -> Self {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;
        let mut built = None;

        let handle = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(HOVER_CARD_WIDTH_PX))
            .mount_persistent(ctx, |c, root| {
                let header_row = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(HOVER_HEADER_HEIGHT_PX))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_between()
                        .gap(sp.sm, px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(header_row, true);
                c.set_a11y_hidden(header_row, true);

                let base_node = c.mount_text_styled(
                    header_row,
                    SmolStr::new_static(""),
                    hover_text_style(
                        &theme,
                        TextRole::PanelTitle,
                        p.text_primary,
                        TextAlign::Start,
                    ),
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(base_node, true);
                c.set_a11y_hidden(base_node, true);

                let total_node = c.mount_text_styled(
                    header_row,
                    SmolStr::new_static(""),
                    hover_text_style(&theme, TextRole::Numeric, p.text_secondary, TextAlign::End),
                    LayoutStyle::default()
                        .width(px(HOVER_TOTAL_WIDTH_PX))
                        .flex_shrink(0.0)
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(total_node, true);
                c.set_a11y_hidden(total_node, true);

                let sections = std::array::from_fn(|_| mount_venue_section(c, root));
                built = Some((base_node, total_node, sections));
            });

        let (base_node, total_node, sections) = built.expect("hover card nodes built");
        Self {
            handle,
            base_node,
            total_node,
            sections,
            active_section_count: 0,
            last_base: None,
            last_total: None,
            last_venues: SmallVec::new(),
        }
    }

    pub const fn root(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.handle.root())
        } else {
            None
        }
    }

    fn exact_size_for(&self, theme: &Theme, section_count: usize) -> LogicalSize {
        let pad_y = theme.spacing.sm.0 * 2.0;
        let gap_y = theme.spacing.xs.0;
        let height = pad_y
            + HOVER_HEADER_HEIGHT_PX
            + (section_count as f32) * (HOVER_SECTION_HEIGHT_PX + gap_y);
        LogicalSize::new(px(HOVER_CARD_WIDTH_PX), px(height))
    }

    pub fn show(
        &mut self,
        ctx: &mut UiContext<'_>,
        tile: &HeatmapTile,
        pointer_world: LogicalPoint,
        lang: &LanguageState,
    ) {
        let theme = &ctx.theme;
        let p = theme.palette;

        if self.last_base.as_ref() != Some(&tile.base_label) {
            ctx.window
                .set_text_paint_only(self.base_node, tile.base_label.clone());
            self.last_base = Some(tile.base_label.clone());
        }
        if self.last_total.as_ref() != Some(&tile.notional_label) {
            ctx.window
                .set_text_paint_only(self.total_node, tile.notional_label.clone());
            self.last_total = Some(tile.notional_label.clone());
        }

        let active_count = tile.venues.len().min(MAX_CARD_VENUES);
        if self.last_venues.as_slice() != tile.venues.as_slice()
            || self.active_section_count != active_count
        {
            self.last_venues.clear();
            self.last_venues
                .extend(tile.venues[..active_count].iter().cloned());
            self.active_section_count = active_count;

            for (idx, sec) in self.sections.iter_mut().enumerate() {
                if idx < active_count {
                    let vb = &tile.venues[idx];
                    if !sec.visible {
                        let _ = ctx.window.set_layout_style(sec.root, section_layout(true));
                        sec.visible = true;
                    }
                    if sec.venue_id != Some(vb.venue) {
                        Icon::new(venue_brand_icon(vb.venue))
                            .icon_size(IconSize::Xs)
                            .color(p.text_secondary)
                            .update_node(ctx.window, sec.venue_icon, p.text_secondary);
                        ctx.window.set_text_paint_only(
                            sec.venue_name,
                            venue_display_name(vb.venue, lang),
                        );
                        sec.venue_id = Some(vb.venue);
                    }
                    sync_quote_row(
                        ctx.window,
                        sec.usdt,
                        vb.usdt_label.as_ref(),
                        &mut sec.usdt_text,
                        &mut sec.usdt_empty,
                    );
                    sync_quote_row(
                        ctx.window,
                        sec.usdc,
                        vb.usdc_label.as_ref(),
                        &mut sec.usdc_text,
                        &mut sec.usdc_empty,
                    );
                } else if sec.visible {
                    let _ = ctx.window.set_layout_style(sec.root, section_layout(false));
                    sec.visible = false;
                    sec.venue_id = None;
                }
            }
        }

        let exact_size = self.exact_size_for(theme, active_count);
        self.handle
            .show_at_point(ctx.window, pointer_world, Some(exact_size), theme);
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.handle.hide(window, theme);
    }

    pub fn apply_theme_or_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
    ) {
        if !window.is_alive(self.handle.root()) {
            return;
        }
        self.handle.apply_theme(window, theme);
        let p = theme.palette;
        window.set_text_content_paint_only(
            self.base_node,
            TextContent::styled(
                self.last_base
                    .clone()
                    .unwrap_or_else(|| SmolStr::new_static("")),
                hover_text_style(
                    theme,
                    TextRole::PanelTitle,
                    p.text_primary,
                    TextAlign::Start,
                ),
            ),
        );
        window.set_text_content_paint_only(
            self.total_node,
            TextContent::styled(
                self.last_total
                    .clone()
                    .unwrap_or_else(|| SmolStr::new_static("")),
                hover_text_style(theme, TextRole::Numeric, p.text_secondary, TextAlign::End),
            ),
        );

        let name_ts = hover_text_style(
            theme,
            TextRole::CompactLabel,
            p.text_secondary,
            TextAlign::Start,
        );
        let label_ts = hover_text_style(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        let val_ts = hover_text_style(theme, TextRole::Numeric, p.text_primary, TextAlign::End);

        for sec in &mut self.sections {
            let _ =
                window.set_visual_style(sec.sep, VisualStyle::default().with_background(p.divider));
            let icon = sec
                .venue_id
                .map_or(IconName::BrandBinance, venue_brand_icon);
            Icon::new(icon)
                .icon_size(IconSize::Xs)
                .color(p.text_secondary)
                .update_node(window, sec.venue_icon, p.text_secondary);
            let venue_text = sec
                .venue_id
                .map_or_else(|| SmolStr::new_static(""), |v| venue_display_name(v, lang));
            window.set_text_content_paint_only(
                sec.venue_name,
                TextContent::styled(venue_text, name_ts.clone()),
            );

            window.set_text_content_paint_only(
                sec.usdt.label_node,
                TextContent::styled(SmolStr::new_static("USDT"), label_ts.clone()),
            );
            window.set_text_content_paint_only(
                sec.usdc.label_node,
                TextContent::styled(SmolStr::new_static("USDC"), label_ts.clone()),
            );

            window.set_text_content_paint_only(
                sec.usdt.value_node,
                TextContent::styled(
                    sec.usdt_text
                        .clone()
                        .unwrap_or_else(|| SmolStr::new_static("")),
                    val_ts.clone(),
                ),
            );
            window.set_text_content_paint_only(
                sec.usdc.value_node,
                TextContent::styled(
                    sec.usdc_text
                        .clone()
                        .unwrap_or_else(|| SmolStr::new_static("")),
                    val_ts.clone(),
                ),
            );

            Icon::new(IconName::Empty)
                .icon_size(IconSize::Xs)
                .color(p.text_dim)
                .update_node(window, sec.usdt.empty_icon_node, p.text_dim);
            Icon::new(IconName::Empty)
                .icon_size(IconSize::Xs)
                .color(p.text_dim)
                .update_node(window, sec.usdc.empty_icon_node, p.text_dim);
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.handle.unmount(window);
    }
}
