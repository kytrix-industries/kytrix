use std::{cell::RefCell, rc::Rc};

use ahash::AHashMap;
use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    color::Color,
    controls::{
        button::{ButtonTone, IconButton, SegmentedControl, SegmentedOption},
        feedback::{Badge, BadgeTone},
        virtual_list::{ScrollCallback, VirtualList, VirtualListHandle, VirtualListModel},
    },
    finance::{
        data_grid::{
            DataGrid, DataGridHandle, DataGridModel, DataGridRowKind, GridColumn,
            GridScrollCallback,
        },
        numeric::NumericText,
    },
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, TerminalPalette, TextRole, blend_over},
    tree::NodeId,
};
use widget::{header::PaneHeaderSlots, services::LanguageState};

use crate::{
    config::MarketIndicesDisplayMode,
    model::{
        MarketIndexDirection, MarketIndexQuote, MarketIndexTopic, MarketIndicesCatalog,
        SelectedMarketIndex, format_percent, format_price, format_signed_change,
    },
};

const GRID_CARD_MIN_WIDTH: f32 = 176.0;
const GRID_CARD_GAP: f32 = 8.0;
const GRID_HORIZONTAL_PADDING: f32 = 20.0;
const GRID_LINE_HEIGHT: f32 = 98.0;

#[derive(Clone, Debug)]
pub enum UiAction {
    OpenSelector,
    CloseSelector,
    ConfirmSelector,
    RetrySelectorManifest,
    SelectCategory(SmolStr),
    FilterSelector(SmolStr),
    ToggleIndex(MarketIndexTopic),
    ScrollSelectorCategories(f32),
    SetSelectorCategoriesScrollY(f32),
    ScrollSelectorList(f32),
    SetSelectorListScrollY(f32),
    SetMode(MarketIndicesDisplayMode),
    ScrollBody(f32),
    SetBodyScrollY(f32),
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

pub fn grid_columns(viewport_width: f32, item_count: usize) -> usize {
    if item_count == 0 {
        return 0;
    }
    let usable = (viewport_width - GRID_HORIZONTAL_PADDING).max(GRID_CARD_MIN_WIDTH);
    let cols = ((usable + GRID_CARD_GAP) / (GRID_CARD_MIN_WIDTH + GRID_CARD_GAP)).floor() as usize;
    cols.clamp(1, item_count)
}

pub fn clear_children_and_layout_cache(ctx: &mut UiContext<'_>, parent: NodeId) {
    ctx.clear_children(parent);
    invalidate_ancestors_layout(ctx, parent);
}

pub fn clear_subtree_layout_cache(ctx: &mut UiContext<'_>, root: NodeId) {
    invalidate_ancestors_layout(ctx, root);
}

pub fn invalidate_ancestors_layout(ctx: &mut UiContext<'_>, _start: NodeId) {
    let root = ctx.root();
    ctx.window.mark_layout_dirty(root);
}

pub fn render_toolbar(
    ctx: &mut UiContext<'_>,
    header_slots: PaneHeaderSlots,
    mode: MarketIndicesDisplayMode,
    choose_disabled: bool,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) {
    clear_children_and_layout_cache(ctx, header_slots.leading);
    clear_children_and_layout_cache(ctx, header_slots.trailing);

    let options = vec![
        SegmentedOption::new("grid", lang.text("widget.market_indices.grid")),
        SegmentedOption::new("table", lang.text("widget.market_indices.table")),
    ];
    let selected_idx = match mode {
        MarketIndicesDisplayMode::Grid => 0,
        MarketIndicesDisplayMode::Table => 1,
    };
    let mode_actions = Rc::clone(actions);
    let mode_wake = dispatcher.clone();
    SegmentedControl::new(options, selected_idx)
        .size(ControlSize::Xs)
        .mount_with(ctx, header_slots.leading, move |idx| {
            let next_mode = if idx == 0 {
                MarketIndicesDisplayMode::Grid
            } else {
                MarketIndicesDisplayMode::Table
            };
            mode_actions.borrow_mut().push(UiAction::SetMode(next_mode));
            mode_wake.wake();
        });

    let choose_actions = Rc::clone(actions);
    let choose_wake = dispatcher.clone();
    IconButton::new(IconName::Plus, lang.text("widget.market_indices.choose"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .disabled(choose_disabled)
        .mount_with(ctx, header_slots.trailing, move || {
            choose_actions.borrow_mut().push(UiAction::OpenSelector);
            choose_wake.wake();
        });

    clear_subtree_layout_cache(ctx, header_slots.leading);
    clear_subtree_layout_cache(ctx, header_slots.trailing);
}

pub enum BodyHandle {
    Grid(VirtualListHandle),
    Table(DataGridHandle, Locale),
}

pub struct BodyRenderState<'a> {
    pub selection: &'a [SelectedMarketIndex],
    pub catalog: Option<&'a MarketIndicesCatalog>,
    pub quotes: &'a AHashMap<MarketIndexTopic, MarketIndexQuote>,
    pub mode: MarketIndicesDisplayMode,
    pub scroll_y: &'a mut f32,
    pub pending_flashes: &'a AHashMap<MarketIndexTopic, MarketIndexDirection>,
    pub body_handle: &'a mut Option<BodyHandle>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn render_body(ctx: &mut UiContext<'_>, body_slot: NodeId, state: &mut BodyRenderState<'_>) {
    if state.selection.is_empty() {
        *state.body_handle = None;
        clear_children_and_layout_cache(ctx, body_slot);

        let root = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Region,
            state.lang.text("widget.names.market_indices"),
            None,
        );
        clear_subtree_layout_cache(ctx, body_slot);
        return;
    }

    let (viewport_w, viewport_h) = ctx
        .window
        .node_geometry(body_slot)
        .map(|g| {
            (
                g.world_rect.size.width.value(),
                g.world_rect.size.height.value(),
            )
        })
        .filter(|&(w, h)| w > 40.0 && h > 40.0)
        .unwrap_or((640.0, 480.0));

    match state.mode {
        MarketIndicesDisplayMode::Grid => {
            render_grid(ctx, body_slot, viewport_w, viewport_h, state);
        }
        MarketIndicesDisplayMode::Table => {
            render_table(ctx, body_slot, viewport_h, state);
        }
    }

    clear_subtree_layout_cache(ctx, body_slot);
}

fn render_grid(
    ctx: &mut UiContext<'_>,
    body_slot: NodeId,
    viewport_w: f32,
    viewport_h: f32,
    state: &mut BodyRenderState<'_>,
) {
    let cols = grid_columns(viewport_w, state.selection.len()).max(1);
    let line_count = state.selection.len().div_ceil(cols);
    let mut model = VirtualListModel::uniform(
        line_count,
        px(GRID_LINE_HEIGHT),
        px((viewport_h - 8.0).max(GRID_LINE_HEIGHT)),
    );
    model.scroll_by(*state.scroll_y);
    *state.scroll_y = model.scroll_y.value();

    let selection = state.selection;
    let catalog = state.catalog;
    let quotes = state.quotes;
    let pending_flashes = state.pending_flashes;
    let lang = state.lang;

    let visible_range = model.visible_range();
    let max_on_screen = (model.viewport_height.value() / GRID_LINE_HEIGHT).ceil() as usize;
    let flash_end = visible_range
        .start
        .saturating_add(max_on_screen)
        .min(visible_range.end);

    let handle = if let Some(BodyHandle::Grid(existing)) = state.body_handle.as_ref()
        && ctx.window.is_alive(existing.root())
    {
        existing.sync_theme(ctx.window, &ctx.theme);
        existing.clone()
    } else {
        clear_children_and_layout_cache(ctx, body_slot);
        let root = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Region,
            lang.text("widget.names.market_indices"),
            None,
        );
        let list_wrap = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::xy(px(0.0), px(4.0)))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let on_scroll: Option<ScrollCallback> = {
            let actions = Rc::clone(state.actions);
            let dispatcher = state.dispatcher.clone();
            Some(Rc::new(RefCell::new(move |delta_y: f32| {
                actions.borrow_mut().push(UiAction::ScrollBody(delta_y));
                dispatcher.wake();
            })))
        };
        let on_scroll_to: Option<ScrollCallback> = {
            let actions = Rc::clone(state.actions);
            let dispatcher = state.dispatcher.clone();
            Some(Rc::new(RefCell::new(move |next_y: f32| {
                actions.borrow_mut().push(UiAction::SetBodyScrollY(next_y));
                dispatcher.wake();
            })))
        };
        let mounted = VirtualList::new(lang.text("widget.names.market_indices"))
            .separators(false)
            .mount(ctx, list_wrap, on_scroll, on_scroll_to);
        *state.body_handle = Some(BodyHandle::Grid(mounted.clone()));
        mounted
    };

    handle.sync_rows(ctx, &model, |ctx, slot, line_idx| {
        let row = ctx.mount_box(
            slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(GRID_LINE_HEIGHT))
                .padding(LogicalEdges::xy(px(10.0), px(4.0)))
                .gap(px(GRID_CARD_GAP), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let line_visible = line_idx >= visible_range.start && line_idx < flash_end;
        for col in 0..cols {
            let item_idx = line_idx * cols + col;
            if let Some(selected) = selection.get(item_idx) {
                let category = catalog.and_then(|c| c.category_of(&selected.topic));
                let quote = quotes.get(&selected.topic).copied();
                let flash = if line_visible {
                    pending_flashes.get(&selected.topic).copied()
                } else {
                    None
                };
                mount_grid_card(ctx, row, selected, category, quote, flash, lang);
            } else {
                ctx.mount_box(
                    row,
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0)),
                    VisualStyle::default(),
                );
            }
        }
    });
}

fn mount_grid_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    selected: &SelectedMarketIndex,
    category: Option<&str>,
    quote: Option<MarketIndexQuote>,
    flash: Option<MarketIndexDirection>,
    lang: &LanguageState,
) {
    let palette = ctx.theme.palette;
    let direction = quote.map_or(MarketIndexDirection::Flat, MarketIndexQuote::direction);
    let (accent, card_bg, pill_bg) = match direction {
        MarketIndexDirection::Up => (
            palette.market_up,
            blend_over(palette.market_up_soft, palette.section_card),
            palette.market_up_soft,
        ),
        MarketIndexDirection::Down => (
            palette.market_down,
            blend_over(palette.market_down_soft, palette.section_card),
            palette.market_down_soft,
        ),
        MarketIndexDirection::Flat => (palette.divider, palette.section_card, palette.hover_veil),
    };

    let card = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .height_percent(1.0)
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(card_bg)
            .with_radius(ctx.theme.radius.base),
    );

    let display_name = SmolStr::new(selected.name.get(lang.current()));
    let code = SmolStr::new(selected.topic.code());
    let price_text = quote.map_or_else(
        || SmolStr::new_static("--"),
        |q| format_price(selected.topic.code(), category, q.last_price),
    );
    ctx.set_a11y(
        card,
        accesskit::Role::Group,
        format_smolstr!("{display_name} ({code})"),
        Some(price_text.clone()),
    );

    ctx.mount_box(
        card,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(3.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(accent),
    );

    let body = ctx.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .width_percent(1.0)
            .min_size(px(0.0), px(0.0))
            .padding(LogicalEdges::xy(px(10.0), px(7.0)))
            .justify_between()
            .overflow_hidden(),
        VisualStyle::default(),
    );

    if let Some(flash_dir) = flash
        && !ctx.theme.config.reduce_motion
    {
        match flash_dir {
            MarketIndexDirection::Up => {
                ctx.trigger_tick_flash(body, true);
            }
            MarketIndexDirection::Down => {
                ctx.trigger_tick_flash(body, false);
            }
            MarketIndexDirection::Flat => {}
        }
    }

    let top_row = ctx.mount_box(
        body,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .min_width(px(0.0))
            .align_center()
            .justify_between()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    mount_single_line_text(
        ctx,
        top_row,
        display_name,
        TextRole::ControlLabel,
        palette.text_primary,
        TextAlign::Start,
        true,
    );
    mount_mono_text(
        ctx,
        top_row,
        code,
        MonoTextSpec {
            role: TextRole::NumericCompact,
            weight: 500,
            color: palette.text_muted,
            align: TextAlign::End,
            grow: false,
        },
    );

    let price_row = ctx.mount_box(
        body,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .min_width(px(0.0))
            .align_center()
            .justify_between()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    let price_color = match quote {
        Some(q) => direction_color(q.direction(), palette.text_primary, palette),
        None => palette.text_muted,
    };
    mount_mono_text(
        ctx,
        price_row,
        price_text,
        MonoTextSpec {
            role: TextRole::DisplayKpi,
            weight: 700,
            color: price_color,
            align: TextAlign::Start,
            grow: true,
        },
    );
    if quote.is_some_and(|q| !q.is_trading) {
        Badge::new(lang.text("widget.market_indices.market_closed"))
            .tone(BadgeTone::Neutral)
            .mount(ctx, price_row);
    }

    let delta_row = ctx.mount_box(
        body,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .min_width(px(0.0))
            .align_center()
            .justify_between()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    let delta_color = match quote {
        Some(q) => direction_color(q.direction(), palette.text_secondary, palette),
        None => palette.text_muted,
    };
    let change_text = quote.map_or_else(
        || SmolStr::new_static("--"),
        |q| format_signed_change(selected.topic.code(), category, q),
    );
    let pct_text = quote.map_or_else(
        || SmolStr::new_static("--"),
        |q| format_percent(q.change_percent()),
    );
    mount_mono_text(
        ctx,
        delta_row,
        change_text,
        MonoTextSpec {
            role: TextRole::Numeric,
            weight: 500,
            color: delta_color,
            align: TextAlign::Start,
            grow: true,
        },
    );

    let pct_pill = ctx.mount_box(
        delta_row,
        LayoutStyle::default()
            .row()
            .padding(LogicalEdges::xy(px(5.0), px(1.0)))
            .align_center()
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(pill_bg)
            .with_radius(ctx.theme.radius.base),
    );
    mount_mono_text(
        ctx,
        pct_pill,
        pct_text,
        MonoTextSpec {
            role: TextRole::NumericCompact,
            weight: 600,
            color: delta_color,
            align: TextAlign::End,
            grow: false,
        },
    );
}

fn render_table(
    ctx: &mut UiContext<'_>,
    body_slot: NodeId,
    viewport_h: f32,
    state: &mut BodyRenderState<'_>,
) {
    let row_height = ctx.theme.chrome.row_height;
    let body_viewport_h = px((viewport_h - 26.0).max(row_height.value()));

    let mut model = DataGridModel::uniform(state.selection.len(), row_height, body_viewport_h);
    model.scroll_to(px(*state.scroll_y));
    *state.scroll_y = model.scroll_y.value();

    let selection = state.selection;
    let catalog = state.catalog;
    let quotes = state.quotes;
    let pending_flashes = state.pending_flashes;
    let lang = state.lang;
    let lang_code = lang.current();

    let visible_range = model.visible_range();
    let max_on_screen =
        (model.viewport_height.value() / row_height.value().max(1.0)).ceil() as usize;
    let flash_end = visible_range
        .start
        .saturating_add(max_on_screen)
        .min(visible_range.end);

    let handle = if let Some(BodyHandle::Table(existing, cached_lang)) = state.body_handle.as_ref()
        && *cached_lang == lang_code
        && ctx.window.is_alive(existing.root())
    {
        existing.sync_theme(ctx.window, &ctx.theme);
        existing.clone()
    } else {
        clear_children_and_layout_cache(ctx, body_slot);
        let root = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Region,
            lang.text("widget.names.market_indices"),
            None,
        );
        let columns = build_table_columns(lang);
        let on_scroll: Option<GridScrollCallback> = {
            let actions = Rc::clone(state.actions);
            let dispatcher = state.dispatcher.clone();
            Some(Rc::new(RefCell::new(move |delta_y: f32| {
                actions.borrow_mut().push(UiAction::ScrollBody(delta_y));
                dispatcher.wake();
            })))
        };
        let on_scroll_to: Option<GridScrollCallback> = {
            let actions = Rc::clone(state.actions);
            let dispatcher = state.dispatcher.clone();
            Some(Rc::new(RefCell::new(move |next_y: f32| {
                actions.borrow_mut().push(UiAction::SetBodyScrollY(next_y));
                dispatcher.wake();
            })))
        };
        let mounted = DataGrid::new(columns)
            .on_scroll(on_scroll)
            .on_scroll_to(on_scroll_to)
            .mount(ctx, root);
        *state.body_handle = Some(BodyHandle::Table(mounted.clone(), lang_code));
        mounted
    };

    handle.sync_rows(
        ctx,
        &model,
        |_| DataGridRowKind::Cells,
        |ctx, cell, row_idx, col_idx, _col| {
            let Some(selected) = selection.get(row_idx) else {
                return;
            };
            let category = catalog.and_then(|c| c.category_of(&selected.topic));
            let quote = quotes.get(&selected.topic).copied();
            let flash = if row_idx >= visible_range.start && row_idx < flash_end {
                pending_flashes.get(&selected.topic).copied()
            } else {
                None
            };
            render_table_cell(ctx, cell, selected, category, quote, col_idx, flash, lang);
        },
    );
}

pub fn build_table_columns(lang: &LanguageState) -> Vec<GridColumn> {
    vec![
        GridColumn::new("index", lang.text("widget.market_indices.index"), 2.2),
        GridColumn::new("latest", lang.text("widget.market_indices.latest"), 1.0).numeric(),
        GridColumn::new("change", lang.text("widget.market_indices.change"), 1.0).numeric(),
        GridColumn::new(
            "change_percent",
            lang.text("widget.market_indices.change_percent"),
            1.0,
        )
        .numeric(),
    ]
}

fn render_table_cell(
    ctx: &mut UiContext<'_>,
    cell: NodeId,
    selected: &SelectedMarketIndex,
    category: Option<&str>,
    quote: Option<MarketIndexQuote>,
    col_idx: usize,
    flash: Option<MarketIndexDirection>,
    lang: &LanguageState,
) {
    let palette = ctx.theme.palette;
    match col_idx {
        0 => {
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
                SmolStr::new(selected.name.get(lang.current())),
                TextRole::ControlLabel,
                palette.text_primary,
                TextAlign::Start,
                true,
            );
            mount_mono_text(
                ctx,
                inner,
                SmolStr::new(selected.topic.code()),
                MonoTextSpec {
                    role: TextRole::NumericCompact,
                    weight: 500,
                    color: palette.text_muted,
                    align: TextAlign::End,
                    grow: false,
                },
            );
            if quote.is_some_and(|q| !q.is_trading) {
                Badge::new(lang.text("widget.market_indices.market_closed"))
                    .tone(BadgeTone::Neutral)
                    .mount(ctx, inner);
            }
        }
        1 => {
            let (text, color) = match quote {
                Some(q) => (
                    format_price(selected.topic.code(), category, q.last_price),
                    direction_color(q.direction(), palette.text_primary, palette),
                ),
                None => (SmolStr::new_static("--"), palette.text_muted),
            };
            mount_cell_numeric(ctx, cell, text, color);
            if let Some(flash_dir) = flash
                && !ctx.theme.config.reduce_motion
            {
                match flash_dir {
                    MarketIndexDirection::Up => {
                        ctx.trigger_tick_flash(cell, true);
                    }
                    MarketIndexDirection::Down => {
                        ctx.trigger_tick_flash(cell, false);
                    }
                    MarketIndexDirection::Flat => {}
                }
            }
        }
        2 => {
            let (text, color) = match quote {
                Some(q) => (
                    format_signed_change(selected.topic.code(), category, q),
                    direction_color(q.direction(), palette.text_secondary, palette),
                ),
                None => (SmolStr::new_static("--"), palette.text_muted),
            };
            mount_cell_numeric(ctx, cell, text, color);
        }
        3 => {
            let (text, color) = match quote {
                Some(q) => (
                    format_percent(q.change_percent()),
                    direction_color(q.direction(), palette.text_secondary, palette),
                ),
                None => (SmolStr::new_static("--"), palette.text_muted),
            };
            mount_cell_numeric(ctx, cell, text, color);
        }
        _ => {}
    }
}

fn direction_color(
    direction: MarketIndexDirection,
    flat_color: Color,
    palette: TerminalPalette,
) -> Color {
    match direction {
        MarketIndexDirection::Up => palette.market_up,
        MarketIndexDirection::Down => palette.market_down,
        MarketIndexDirection::Flat => flat_color,
    }
}

fn mount_single_line_text(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    text: SmolStr,
    role: TextRole,
    color: Color,
    align: TextAlign,
    grow: bool,
) -> NodeId {
    let mut style = ctx.theme.text_style(role, color);
    style.align = align;
    style.wrap = TextWrap::NoWrap;
    style.overflow = TextOverflow::Ellipsis;
    style.max_lines = Some(1);
    let layout = if grow {
        LayoutStyle::default()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0)
    } else {
        LayoutStyle::default().flex_shrink(0.0)
    };
    ctx.mount_text_styled(parent, text, style, layout)
}

struct MonoTextSpec {
    role: TextRole,
    weight: u16,
    color: Color,
    align: TextAlign,
    grow: bool,
}

fn mount_mono_text(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    text: SmolStr,
    spec: MonoTextSpec,
) -> NodeId {
    let mut style = ctx.theme.text_style(spec.role, spec.color);
    style.font_weight = spec.weight;
    style.align = spec.align;
    style.wrap = TextWrap::NoWrap;
    style.overflow = TextOverflow::Ellipsis;
    style.max_lines = Some(1);
    let layout = if spec.grow {
        LayoutStyle::default()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0)
    } else {
        LayoutStyle::default().flex_shrink(0.0)
    };
    ctx.mount_text_styled(parent, text, style, layout)
}

fn mount_cell_numeric(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    value: SmolStr,
    color: Color,
) -> NodeId {
    let node = NumericText::raw(value)
        .color(color)
        .align(TextAlign::End)
        .mount(
            ctx,
            parent,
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
    node
}
