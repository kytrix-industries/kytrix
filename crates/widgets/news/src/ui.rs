use std::{cell::RefCell, rc::Rc};

use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    color::Color,
    controls::{
        button::{ButtonTone, IconButton},
        feedback::{Badge, BadgeTone},
        virtual_list::{ScrollCallback, VirtualList, VirtualListHandle, VirtualListModel},
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
        surface::EmptyState,
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::model::{NewsCategory, NewsItem, format_timestamp, news_source_label};

pub const ROW_ESTIMATE_HEIGHT: f32 = 84.0;

#[derive(Clone, Debug, PartialEq)]
pub enum UiAction {
    ToggleSound,
    ScrollFeed(f32),
    SetScrollY(f32),
    OpenLink(SmolStr),
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

pub const fn sound_toggle_icon(sound_enabled: bool) -> IconName {
    if sound_enabled {
        IconName::VolumeOn
    } else {
        IconName::VolumeOff
    }
}

pub const fn category_badge_tone(category: NewsCategory) -> BadgeTone {
    match category {
        NewsCategory::General => BadgeTone::Neutral,
        NewsCategory::Crypto => BadgeTone::Warning,
        NewsCategory::Political => BadgeTone::Info,
    }
}

pub fn clear_children_and_layout_cache(ctx: &mut UiContext<'_>, parent: NodeId) {
    ctx.clear_children(parent);
    invalidate_ancestors_layout(ctx, parent);
}

pub fn clear_subtree_layout_cache(ctx: &mut UiContext<'_>, root: NodeId) {
    invalidate_ancestors_layout(ctx, root);
}

fn invalidate_ancestors_layout(ctx: &mut UiContext<'_>, _start: NodeId) {
    let root = ctx.root();
    ctx.window.mark_layout_dirty(root);
}

pub fn render_toolbar(
    ctx: &mut UiContext<'_>,
    toolbar_slot: NodeId,
    sound_enabled: bool,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) {
    clear_children_and_layout_cache(ctx, toolbar_slot);

    let icon = sound_toggle_icon(sound_enabled);
    let label = if sound_enabled {
        lang.text("widget.news.disable_sound")
    } else {
        lang.text("widget.news.enable_sound")
    };
    let state_value = if sound_enabled {
        SmolStr::new_static("on")
    } else {
        SmolStr::new_static("off")
    };

    let q = Rc::clone(actions);
    let wake = dispatcher.clone();
    let button = IconButton::new(icon, label.clone())
        .size(ControlSize::Xs)
        .tone(ButtonTone::Default)
        .active(!sound_enabled)
        .mount_with(ctx, toolbar_slot, move || {
            q.borrow_mut().push(UiAction::ToggleSound);
            wake.wake();
        });
    ctx.set_a11y(
        button.root(),
        accesskit::Role::Button,
        label,
        Some(state_value),
    );
    clear_subtree_layout_cache(ctx, toolbar_slot);
}

pub struct BodyRenderInput<'a> {
    pub items: &'a [NewsItem],
    pub time_zone: UtcOffset,
    pub scroll_y: &'a mut f32,
    pub fallback_height: f32,
    pub flash_item_id: Option<u64>,
    pub list_handle: &'a mut Option<VirtualListHandle>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn render_body(ctx: &mut UiContext<'_>, body_slot: NodeId, input: &mut BodyRenderInput<'_>) {
    if input.items.is_empty() {
        *input.list_handle = None;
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
            input.lang.text("widget.names.news"),
            None,
        );
        EmptyState::new(input.lang.text("common.no_data"))
            .icon(Some(IconName::Bell))
            .mount(ctx, root);
        clear_subtree_layout_cache(ctx, body_slot);
        return;
    }

    let viewport_h = ctx
        .window
        .node_geometry(body_slot)
        .map(|g| g.world_rect.size.height.value())
        .filter(|&h| h > 40.0)
        .unwrap_or(input.fallback_height)
        .max(ROW_ESTIMATE_HEIGHT);

    let mut model =
        VirtualListModel::uniform(input.items.len(), px(ROW_ESTIMATE_HEIGHT), px(viewport_h));
    model.list.overscan = 0;
    model.scroll_by(*input.scroll_y);
    *input.scroll_y = model.scroll_y.value();

    let items = input.items;
    let row_env = RowRenderEnv {
        time_zone: input.time_zone,
        flash_item_id: input.flash_item_id,
        actions: input.actions,
        dispatcher: input.dispatcher,
        lang: input.lang,
    };

    if let Some(handle) = input
        .list_handle
        .as_ref()
        .filter(|h| ctx.window.is_alive(h.root()))
    {
        handle.sync_theme(ctx.window, &ctx.theme);
        handle.sync_rows(ctx, &model, |ctx, slot, row_idx| {
            if let Some(item) = items.get(row_idx) {
                render_news_row(ctx, slot, item, &row_env);
            }
        });
        clear_subtree_layout_cache(ctx, body_slot);
        return;
    }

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
        input.lang.text("widget.names.news"),
        None,
    );

    let on_scroll: Option<ScrollCallback> = {
        let q = Rc::clone(input.actions);
        let wake = input.dispatcher.clone();
        Some(Rc::new(RefCell::new(move |delta_y: f32| {
            q.borrow_mut().push(UiAction::ScrollFeed(delta_y));
            wake.wake();
        })))
    };
    let on_scroll_to: Option<ScrollCallback> = {
        let q = Rc::clone(input.actions);
        let wake = input.dispatcher.clone();
        Some(Rc::new(RefCell::new(move |next_y: f32| {
            q.borrow_mut().push(UiAction::SetScrollY(next_y));
            wake.wake();
        })))
    };

    let handle = VirtualList::new(input.lang.text("widget.news.scroll_vertical"))
        .separators(true)
        .mount(ctx, root, on_scroll, on_scroll_to);
    handle.sync_rows(ctx, &model, |ctx, slot, row_idx| {
        if let Some(item) = items.get(row_idx) {
            render_news_row(ctx, slot, item, &row_env);
        }
    });
    *input.list_handle = Some(handle);

    clear_subtree_layout_cache(ctx, body_slot);
}

struct RowRenderEnv<'a> {
    time_zone: UtcOffset,
    flash_item_id: Option<u64>,
    actions: &'a UiActionQueue,
    dispatcher: &'a Dispatcher,
    lang: &'a LanguageState,
}

fn render_news_row(ctx: &mut UiContext<'_>, slot: NodeId, item: &NewsItem, env: &RowRenderEnv<'_>) {
    let time_text = format_timestamp(item.timestamp, env.time_zone);
    let category_text = env.lang.text(item.category.label_key());
    let a11y_label = t!(
        env.lang.translate(),
        "widget.news.item",
        category = category_text,
        time = time_text
    );
    ctx.set_a11y(slot, accesskit::Role::ListItem, a11y_label, None);

    let row_box = ctx.mount_box(
        slot,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(10.0), px(8.0)))
            .gap(px(0.0), px(4.0)),
        VisualStyle::default(),
    );

    if env.flash_item_id == Some(item.id) {
        let peak = ctx.theme.palette.info.with_opacity(0.20);
        ctx.animate_fill(row_box, peak, Color::TRANSPARENT, 0.42);
    }

    let meta = ctx.mount_box(
        row_box,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );

    let meta_left = ctx.mount_box(
        meta,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .align_center()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let mut badge = Badge::new(category_text).tone(category_badge_tone(item.category));
    badge.tabular = false;
    badge.mount(ctx, meta_left);

    let source_label = match &item.channel {
        Some(ch) => format_smolstr!("{} · {ch}", news_source_label(item.source)),
        None => SmolStr::new_static(news_source_label(item.source)),
    };
    let mut source_style = ctx
        .theme
        .text_style(TextRole::Meta, ctx.theme.palette.text_muted);
    source_style.wrap = TextWrap::NoWrap;
    source_style.overflow = TextOverflow::Ellipsis;
    source_style.max_lines = Some(1);
    ctx.mount_text_styled(
        meta_left,
        source_label,
        source_style,
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );

    ctx.mount_text(
        meta,
        time_text,
        TextRole::NumericCompact,
        ctx.theme.palette.text_muted,
        LayoutStyle::default().flex_shrink(0.0),
    );

    if let Some(title) = &item.title {
        let title_style = ctx
            .theme
            .text_style(TextRole::PanelTitle, ctx.theme.palette.text_primary)
            .with_wrap(TextWrap::Word);
        ctx.mount_text_styled(
            row_box,
            title.clone(),
            title_style,
            LayoutStyle::default().width_percent(1.0),
        );
    }

    let body_color = if item.title.is_some() {
        ctx.theme.palette.text_secondary
    } else {
        ctx.theme.palette.text_primary
    };
    let body_style = ctx
        .theme
        .text_style(TextRole::Body, body_color)
        .with_wrap(TextWrap::Word);
    ctx.mount_text_styled(
        row_box,
        item.content.clone(),
        body_style,
        LayoutStyle::default().width_percent(1.0),
    );

    if let Some(url) = &item.url {
        let link_row = ctx.mount_box(
            row_box,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        ctx.set_a11y(link_row, accesskit::Role::Link, url.clone(), None);
        ctx.set_cursor(link_row, Cursor::Pointer);
        ctx.set_focusable(link_row, FocusPolicy::TabStop);
        Icon::new(IconName::ExternalLink)
            .icon_size(IconSize::Xs)
            .color(ctx.theme.palette.info)
            .mount(ctx, link_row);
        let mut link_style = ctx
            .theme
            .text_style(TextRole::Meta, ctx.theme.palette.info)
            .with_wrap(TextWrap::Anywhere);
        link_style.underline = true;
        ctx.mount_text_styled(
            link_row,
            url.clone(),
            link_style,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let q = Rc::clone(env.actions);
        let wake = env.dispatcher.clone();
        let target_url = url.clone();
        wire_click_handler(ctx, link_row, false, move || {
            q.borrow_mut().push(UiAction::OpenLink(target_url.clone()));
            wake.wake();
        });
    }
}
