use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui_core::{
    color::Color,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    platform::types::Dispatcher,
    resources::{ImageContent, ImageFit},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextSpan, TextWrap},
    tree::{DirtyFlags, NodeId, NodeKind, VirtualListState},
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone, IconButton},
        virtual_list::{ScrollCallback, VirtualList, VirtualListModel},
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
        surface::ContentBox,
    },
    theme::{ControlSize, SurfaceRole, TextRole, blend_over},
};
use widget::services::LanguageState;

use crate::model::{
    DialogPage, MediaEntry, TweetAuthor, TweetFeed, TweetItem, TweetMediaItem, TweetMediaKind,
    TweetTextLink, format_tweet_time, tweet_url,
};

pub const AVATAR_SIZE_PX: f32 = 36.0;
pub const QUOTE_AVATAR_SIZE_PX: f32 = 24.0;
pub const DEFAULT_FEED_VIEWPORT_HEIGHT_PX: f32 = 440.0;
pub const DEFAULT_FEED_VIEWPORT_WIDTH_PX: f32 = 640.0;

#[derive(Clone, Debug)]
pub enum UiAction {
    OpenManageDialog,
    CloseManageDialog,
    SelectDialogPage(DialogPage),
    RefreshSelections,
    SetFilterText(SmolStr),
    SetSearchQuery(SmolStr),
    SubmitSearch,
    AddAccount(SmolStr),
    DeleteAccount(SmolStr),
    ScrollFeed(f32),
    ScrollDialogMonitored(f32),
    ScrollDialogResults(f32),
    RetryMedia(SmolStr),
    OpenUrl(SmolStr),
    ClickTweetText {
        node: NodeId,
        position: LogicalPoint,
        links: Arc<[TweetTextLink]>,
        fallback_url: SmolStr,
    },
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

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

pub fn render_avatar(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    avatar_url: &SmolStr,
    display_name: &str,
    size: f32,
    media: &AHashMap<SmolStr, MediaEntry>,
) -> NodeId {
    let radius = px(size * 0.5);
    if !avatar_url.is_empty()
        && let Some(MediaEntry::Ready { resource_id, image }) = media.get(avatar_url)
    {
        let content = ImageContent::new(*resource_id, Arc::clone(image)).with_fit(ImageFit::Cover);
        let node = ctx.mount_image(
            parent,
            content,
            LayoutStyle::default()
                .size(px(size), px(size))
                .flex_shrink(0.0),
            radius,
        );
        ctx.set_a11y(
            node,
            accesskit::Role::Image,
            SmolStr::new(display_name),
            None,
        );
        return node;
    }

    let initial = display_name
        .trim_start_matches('@')
        .chars()
        .next()
        .map_or_else(
            || SmolStr::new_static("X"),
            |ch| SmolStr::new(ch.to_uppercase().to_string()),
        );
    let circle = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .size(px(size), px(size))
            .align_center()
            .justify_center()
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(ctx.theme.palette.accent_soft)
            .with_border(px(1.0), ctx.theme.palette.accent_border)
            .with_radius(radius),
    );
    let mut style = ctx
        .theme
        .text_style(TextRole::Micro, ctx.theme.palette.accent)
        .with_weight(600);
    style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(
        circle,
        initial,
        style,
        LayoutStyle::default().flex_shrink(0.0),
    );
    circle
}

pub struct ToolbarRenderState<'a> {
    pub toolbar_slot: NodeId,
    pub signed_in: bool,
    pub monitored_count: Option<usize>,
    pub effective_limit: Option<usize>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn render_toolbar(ctx: &mut UiContext<'_>, state: ToolbarRenderState<'_>) {
    let ToolbarRenderState {
        toolbar_slot,
        signed_in,
        monitored_count,
        effective_limit,
        actions,
        dispatcher,
        lang,
    } = state;
    clear_children_and_layout_cache(ctx, toolbar_slot);

    if signed_in && let (Some(count), Some(limit)) = (monitored_count, effective_limit) {
        let label = format_smolstr!("{count}/{limit}");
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
        let quota_a11y = t!(
            lang.translate(),
            "widget.x.monitored_accounts",
            current = count,
            limit = limit
        );
        ctx.set_a11y(
            pill,
            accesskit::Role::Status,
            quota_a11y,
            Some(label.clone()),
        );
        Icon::new(IconName::Globe)
            .size(px(11.0))
            .color(if count >= limit && limit > 0 {
                ctx.theme.palette.warning
            } else {
                ctx.theme.palette.text_muted
            })
            .mount(ctx, pill);
        let mut style = ctx
            .theme
            .text_style(TextRole::Micro, ctx.theme.palette.text_secondary);
        style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(pill, label, style, LayoutStyle::default().flex_shrink(0.0));
    }

    let manage_queue = Rc::clone(actions);
    let manage_wake = dispatcher.clone();
    IconButton::new(IconName::Sliders, lang.text("widget.x.manage"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .disabled(!signed_in)
        .mount_with(ctx, toolbar_slot, move || {
            manage_queue.borrow_mut().push(UiAction::OpenManageDialog);
            manage_wake.wake();
        });

    clear_subtree_layout_cache(ctx, toolbar_slot);
}

pub fn estimate_tweet_row_height(item: &TweetItem, avail_width: f32) -> f32 {
    let (displayed, reposted) = item.displayed();
    let content_w = (avail_width - 76.0).max(160.0);
    let mut height = 56.0;
    if reposted {
        height += 20.0;
    }
    height += estimate_text_height(displayed.text.text.as_str(), content_w);
    height += estimate_gallery_height(displayed.media.len(), false);
    if let Some(quoted) = displayed.quoted() {
        let quote_w = (content_w - 52.0).max(120.0);
        height += 48.0;
        height += estimate_text_height(quoted.text.text.as_str(), quote_w);
        height += estimate_gallery_height(quoted.media.len(), true);
    }
    height.max(68.0)
}

fn estimate_text_height(text: &str, width: f32) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let chars_per_line = (width / 7.2).max(16.0);
    let mut lines = 0usize;
    for paragraph in text.split('\n') {
        let count = paragraph.chars().count().max(1);
        lines += ((count as f32) / chars_per_line).ceil() as usize;
    }
    (lines.max(1) as f32) * 19.0 + 6.0
}

fn estimate_gallery_height(media_count: usize, in_quote: bool) -> f32 {
    match media_count.min(4) {
        0 => 0.0,
        1 => {
            if in_quote {
                124.0
            } else {
                168.0
            }
        }
        2 => {
            if in_quote {
                108.0
            } else {
                140.0
            }
        }
        _ => {
            if in_quote {
                168.0
            } else {
                210.0
            }
        }
    }
}

pub fn build_feed_virtual_model(
    feed: &TweetFeed,
    avail_width: f32,
    viewport_height: LogicalPx,
) -> VirtualListModel {
    let extents: Vec<f32> = (0..feed.len())
        .filter_map(|idx| feed.get(idx))
        .map(|item| estimate_tweet_row_height(item, avail_width))
        .collect();
    let avg = if extents.is_empty() {
        112.0
    } else {
        extents.iter().sum::<f32>() / extents.len() as f32
    };
    VirtualListModel {
        list: VirtualListState::uniform(extents.len(), px(avg), 0),
        scroll_y: LogicalPx::ZERO,
        viewport_height: viewport_height.max(px(80.0)),
        keep_on_newest: false,
    }
}

pub struct FeedRenderState<'a> {
    pub body_slot: NodeId,
    pub feed: &'a TweetFeed,
    pub media: &'a AHashMap<SmolStr, MediaEntry>,
    pub scroll_y: &'a mut f32,
    pub viewport_width: f32,
    pub viewport_height: LogicalPx,
    pub time_zone: UtcOffset,
    pub flash_tweet_id: Option<&'a str>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub fn render_feed(ctx: &mut UiContext<'_>, state: FeedRenderState<'_>) {
    let FeedRenderState {
        body_slot,
        feed,
        media,
        scroll_y,
        viewport_width,
        viewport_height,
        time_zone,
        flash_tweet_id,
        actions,
        dispatcher,
        lang,
    } = state;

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

    let mut model = build_feed_virtual_model(feed, viewport_width, viewport_height);
    if feed.is_empty() {
        *scroll_y = 0.0;
    } else {
        model.scroll_by(*scroll_y);
        *scroll_y = model.scroll_y.value();
    }

    let on_scroll: Option<ScrollCallback> = if feed.is_empty() {
        None
    } else {
        let queue = Rc::clone(actions);
        let wake = dispatcher.clone();
        Some(Rc::new(RefCell::new(move |delta_y: f32| {
            queue.borrow_mut().push(UiAction::ScrollFeed(delta_y));
            wake.wake();
        })))
    };

    let env = TweetRowEnv {
        feed,
        media,
        viewport_width,
        time_zone,
        actions,
        dispatcher,
        lang,
    };

    VirtualList::new(lang.text("widget.names.x"))
        .separators(true)
        .empty_title(lang.text("common.no_data"))
        .mount(ctx, root, &model, on_scroll, |ctx, slot, index| {
            let Some(item) = feed.get(index) else {
                return;
            };
            render_tweet_row(
                ctx,
                slot,
                item,
                flash_tweet_id == Some(item.tweet_id.as_str()),
                &env,
            );
        });

    clear_subtree_layout_cache(ctx, body_slot);
}

struct TweetRowEnv<'a> {
    feed: &'a TweetFeed,
    media: &'a AHashMap<SmolStr, MediaEntry>,
    viewport_width: f32,
    time_zone: UtcOffset,
    actions: &'a UiActionQueue,
    dispatcher: &'a Dispatcher,
    lang: &'a LanguageState,
}

fn render_tweet_row(
    ctx: &mut UiContext<'_>,
    slot: NodeId,
    item: &TweetItem,
    should_flash: bool,
    env: &TweetRowEnv<'_>,
) {
    let outer_author = env.feed.author(item.x_user_id.as_str());
    let (displayed, reposted) = item.displayed();
    let author = env.feed.author(displayed.x_user_id.as_str());
    let formatted_time = format_tweet_time(displayed.timestamp, env.time_zone);
    let handle = format_smolstr!("@{}", author.username);
    let open_url = tweet_url(author.username.as_str(), displayed.tweet_id.as_str());

    let row_a11y = t!(
        env.lang.translate(),
        "widget.x.tweet",
        author = handle,
        time = formatted_time
    );
    ctx.set_a11y(slot, accesskit::Role::ListItem, row_a11y, None);

    let row = ctx.mount_box(
        slot,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(12.0), px(10.0)))
            .gap(px(0.0), px(6.0))
            .min_width(px(0.0))
            .flex_shrink(0.0)
            .overflow_hidden(),
        ctx.theme.surface_visual(SurfaceRole::FlatRow),
    );
    ctx.set_cursor(row, Cursor::Pointer);
    wire_open_url_click(ctx, row, open_url.clone(), env.actions, env.dispatcher);

    if should_flash {
        let peak = ctx.theme.palette.accent_soft;
        ctx.animate_fill(row, peak, Color::TRANSPARENT, 0.36);
    }

    if reposted {
        render_repost_banner(ctx, row, &outer_author, env.lang);
    }

    render_tweet_content(
        ctx,
        row,
        TweetContentView {
            tweet: displayed,
            author: &author,
            handle: &handle,
            formatted_time: &formatted_time,
            open_url: &open_url,
            in_quote: false,
        },
        env,
    );
}

fn render_repost_banner(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    reposter: &TweetAuthor,
    lang: &LanguageState,
) {
    let banner = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::new(
                px(0.0),
                px(0.0),
                px(0.0),
                px(AVATAR_SIZE_PX + 10.0),
            ))
            .align_center()
            .gap(px(5.0), px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    Icon::new(IconName::Repeat)
        .size(px(12.0))
        .color(ctx.theme.palette.text_muted)
        .mount(ctx, banner);
    let label = t!(
        lang.translate(),
        "widget.x.reposted",
        name = reposter.display_name
    );
    let mut style = ctx
        .theme
        .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
    style.wrap = TextWrap::NoWrap;
    style.overflow = TextOverflow::Ellipsis;
    style.max_lines = Some(1);
    ctx.mount_text_styled(
        banner,
        label,
        style,
        LayoutStyle::default()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0),
    );
}

struct TweetContentView<'a> {
    tweet: &'a TweetItem,
    author: &'a TweetAuthor,
    handle: &'a SmolStr,
    formatted_time: &'a SmolStr,
    open_url: &'a SmolStr,
    in_quote: bool,
}

fn render_tweet_content(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    view: TweetContentView<'_>,
    env: &TweetRowEnv<'_>,
) {
    let TweetContentView {
        tweet,
        author,
        handle,
        formatted_time,
        open_url,
        in_quote,
    } = view;
    let body_row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .gap(px(10.0), px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let avatar_size = if in_quote {
        QUOTE_AVATAR_SIZE_PX
    } else {
        AVATAR_SIZE_PX
    };
    render_avatar(
        ctx,
        body_row,
        &author.avatar_url,
        author.display_name.as_str(),
        avatar_size,
        env.media,
    );

    let col = ctx.mount_box(
        body_row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0)
            .gap(px(0.0), px(5.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    render_author_header(ctx, col, author, handle, formatted_time);

    if !tweet.text.is_empty() {
        render_tweet_text(
            ctx,
            col,
            tweet.text.text.clone(),
            Arc::clone(&tweet.text.links),
            open_url.clone(),
            env.actions,
            env.dispatcher,
        );
    }

    if !tweet.media.is_empty() {
        let max_w = if in_quote {
            (env.viewport_width - 124.0).clamp(150.0, 380.0)
        } else {
            (env.viewport_width - 80.0).clamp(180.0, 480.0)
        };
        render_media_gallery(ctx, col, &tweet.media, max_w, in_quote, env);
    }

    if !in_quote && let Some(quoted) = tweet.quoted() {
        render_quote_card(ctx, col, quoted, env);
    }
}

fn render_author_header(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    author: &TweetAuthor,
    handle: &SmolStr,
    formatted_time: &SmolStr,
) {
    let header = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(px(6.0), px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let mut name_style = ctx
        .theme
        .text_style(TextRole::Label, ctx.theme.palette.text_primary)
        .with_weight(600);
    name_style.wrap = TextWrap::NoWrap;
    name_style.overflow = TextOverflow::Ellipsis;
    name_style.max_lines = Some(1);
    ctx.mount_text_styled(
        header,
        author.display_name.clone(),
        name_style,
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );

    if author.verified {
        Icon::new(IconName::CheckCircle)
            .size(px(12.0))
            .color(ctx.theme.palette.accent)
            .mount(ctx, header);
    }

    let mut handle_style = ctx
        .theme
        .text_style(TextRole::Meta, ctx.theme.palette.text_muted);
    handle_style.wrap = TextWrap::NoWrap;
    handle_style.overflow = TextOverflow::Ellipsis;
    handle_style.max_lines = Some(1);
    ctx.mount_text_styled(
        header,
        handle.clone(),
        handle_style,
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    );

    let mut time_style = ctx
        .theme
        .text_style(TextRole::Micro, ctx.theme.palette.text_muted)
        .with_tabular_nums(true);
    time_style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(
        header,
        formatted_time.clone(),
        time_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
}

fn render_tweet_text(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    text: SmolStr,
    links: Arc<[TweetTextLink]>,
    fallback_url: SmolStr,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
) -> NodeId {
    let mut style = ctx
        .theme
        .text_style(TextRole::Body, ctx.theme.palette.text_primary);
    style.wrap = TextWrap::Word;
    let spans: Vec<TextSpan> = links
        .iter()
        .map(|link| TextSpan {
            start: link.range.start,
            end: link.range.end,
            color: Some(ctx.theme.palette.accent),
            font_weight: None,
            font_slant: None,
            underline: Some(true),
        })
        .collect();
    let node = ctx
        .window
        .tree
        .create_node(
            parent,
            NodeKind::Text(UiContext::alloc_text_id()),
            Rc::new(LayoutStyle::default().width_percent(1.0).min_width(px(0.0))),
            VisualStyle::default_arc(),
        )
        .expect("tweet text requires live parent");
    ctx.window.texts.set(
        node,
        TextContent {
            text,
            spans,
            style_override: Some(style),
            version: 1,
        },
    );
    ctx.window.mark_scene_dirty();

    if !links.is_empty() {
        ctx.set_cursor(node, Cursor::Pointer);
        let queue = Rc::clone(actions);
        let wake = dispatcher.clone();
        ctx.window
            .interaction
            .on_event(node, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::Click {
                    position,
                    button: PointerButton::Primary,
                    ..
                } = ev.event
                {
                    queue.borrow_mut().push(UiAction::ClickTweetText {
                        node,
                        position,
                        links: Arc::clone(&links),
                        fallback_url: fallback_url.clone(),
                    });
                    wake.wake();
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
    }
    node
}

fn render_media_gallery(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    media: &[TweetMediaItem],
    max_width: f32,
    in_quote: bool,
    env: &TweetRowEnv<'_>,
) {
    let count = media.len().min(4);
    if count == 0 {
        return;
    }
    let gap = 6.0_f32;
    let columns = if count == 1 { 1 } else { 2 };
    let rows = if count > 2 { 2 } else { 1 };
    let base_h: f32 = if in_quote { 116.0 } else { 156.0 };
    let tile_h = match count {
        1 => base_h,
        2 => (base_h * 0.85).max(96.0),
        _ => (base_h * 0.62).max(84.0),
    };
    let tile_w = if count == 1 {
        max_width.min(tile_h * media[0].aspect_ratio()).max(140.0)
    } else {
        ((max_width - gap) * 0.5).max(80.0)
    };
    let grid_w = tile_w * columns as f32 + gap * (columns - 1) as f32;

    let grid = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width(px(grid_w))
            .gap(px(0.0), px(gap))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let mut idx = 0usize;
    for _ in 0..rows {
        let row_box = ctx.mount_box(
            grid,
            LayoutStyle::default()
                .row()
                .width(px(grid_w))
                .gap(px(gap), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let mut in_row = 0usize;
        while in_row < columns && idx < count {
            render_media_tile(ctx, row_box, &media[idx], tile_w, tile_h, env);
            in_row += 1;
            idx += 1;
        }
    }
}

fn render_media_tile(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    item: &TweetMediaItem,
    width: f32,
    height: f32,
    env: &TweetRowEnv<'_>,
) {
    let radius = ctx.theme.radius.control;
    let tile = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .size(px(width), px(height))
            .align_center()
            .justify_center()
            .relative()
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(ctx.theme.palette.content)
            .with_border(px(1.0), ctx.theme.palette.divider)
            .with_radius(radius),
    );

    let state = env.media.get(&item.url);
    match state {
        Some(MediaEntry::Ready { resource_id, image }) => {
            let content =
                ImageContent::new(*resource_id, Arc::clone(image)).with_fit(ImageFit::Cover);
            let img_node = ctx.mount_image(
                tile,
                content,
                LayoutStyle::default().size(px(width), px(height)),
                radius,
            );
            let label = if item.kind == TweetMediaKind::Gif && item.poster_only {
                SmolStr::new_static("GIF")
            } else {
                item.url.clone()
            };
            ctx.set_a11y(img_node, accesskit::Role::Image, label, None);
        }
        Some(MediaEntry::Failed) => {
            let failed_label = env.lang.text("widget.x.media_load_failed");
            ctx.set_a11y(tile, accesskit::Role::Group, failed_label.clone(), None);
            let col = ctx.mount_box(
                tile,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center()
                    .padding(LogicalEdges::all(px(6.0)))
                    .gap(px(0.0), px(4.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            Icon::new(IconName::AlertTriangle)
                .size(px(15.0))
                .color(ctx.theme.palette.danger)
                .mount(ctx, col);
            let mut msg_style = ctx
                .theme
                .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
            msg_style.wrap = TextWrap::NoWrap;
            msg_style.overflow = TextOverflow::Ellipsis;
            msg_style.max_lines = Some(1);
            msg_style.align = ui_core::text::shaper::TextAlign::Center;
            ctx.mount_text_styled(
                col,
                failed_label,
                msg_style,
                LayoutStyle::default()
                    .width(px((width - 12.0).max(20.0)))
                    .flex_shrink(1.0),
            );
            let retry_url = item.url.clone();
            let queue = Rc::clone(env.actions);
            let wake = env.dispatcher.clone();
            Button::new(env.lang.text("common.retry"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ctx, col, move || {
                    queue
                        .borrow_mut()
                        .push(UiAction::RetryMedia(retry_url.clone()));
                    wake.wake();
                });
            return;
        }
        Some(MediaEntry::Loading) | None => {
            Icon::new(IconName::Clock)
                .size(px(16.0))
                .color(ctx.theme.palette.text_muted)
                .mount(ctx, tile);
        }
    }

    if item.kind == TweetMediaKind::Video {
        let badge_dim = 32.0_f32;
        let ox = ((width - badge_dim) * 0.5).max(4.0);
        let oy = ((height - badge_dim) * 0.5).max(4.0);
        let badge = ctx.mount_box(
            tile,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(ox), px(oy))
                .size(px(badge_dim), px(badge_dim))
                .align_center()
                .justify_center(),
            VisualStyle::default()
                .with_background(Color::rgba8(10, 14, 22, 196))
                .with_border(px(1.0), Color::rgba8(255, 255, 255, 84))
                .with_radius(px(badge_dim * 0.5)),
        );
        ctx.set_z_index(badge, 2);
        ctx.set_a11y(
            badge,
            accesskit::Role::Image,
            SmolStr::new_static("Video"),
            None,
        );
        Icon::new(IconName::Play)
            .size(px(14.0))
            .color(Color::WHITE)
            .mount(ctx, badge);
    } else if item.kind == TweetMediaKind::Gif && item.poster_only {
        let gif_badge = ctx.mount_box(
            tile,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(6.0), px((height - 24.0).max(4.0)))
                .row()
                .height(px(18.0))
                .padding(LogicalEdges::xy(px(5.0), px(0.0)))
                .align_center(),
            VisualStyle::default()
                .with_background(Color::rgba8(10, 14, 22, 196))
                .with_radius(px(4.0)),
        );
        ctx.set_z_index(gif_badge, 2);
        let mut ts = ctx.theme.text_style(TextRole::Micro, Color::WHITE);
        ts.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(
            gif_badge,
            SmolStr::new_static("GIF"),
            ts,
            LayoutStyle::default().flex_shrink(0.0),
        );
    }
}

fn render_quote_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    quoted: &TweetItem,
    env: &TweetRowEnv<'_>,
) {
    let author = env.feed.author(quoted.x_user_id.as_str());
    let handle = format_smolstr!("@{}", author.username);
    let formatted_time = format_tweet_time(quoted.timestamp, env.time_zone);
    let open_url = tweet_url(author.username.as_str(), quoted.tweet_id.as_str());

    let card = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::all(px(8.0)))
            .gap(px(0.0), px(4.0))
            .min_width(px(0.0))
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(ctx.theme.palette.content)
            .with_border(px(1.0), ctx.theme.palette.divider)
            .with_radius(ctx.theme.radius.panel),
    );
    ctx.set_cursor(card, Cursor::Pointer);
    ctx.set_a11y(
        card,
        accesskit::Role::Group,
        t!(
            env.lang.translate(),
            "widget.x.tweet",
            author = handle,
            time = formatted_time
        ),
        None,
    );
    wire_open_url_click(ctx, card, open_url.clone(), env.actions, env.dispatcher);

    render_tweet_content(
        ctx,
        card,
        TweetContentView {
            tweet: quoted,
            author: &author,
            handle: &handle,
            formatted_time: &formatted_time,
            open_url: &open_url,
            in_quote: true,
        },
        env,
    );
}

fn wire_open_url_click(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    url: SmolStr,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
) {
    let queue = Rc::clone(actions);
    let wake = dispatcher.clone();
    wire_click_handler(ctx, node, false, move || {
        queue.borrow_mut().push(UiAction::OpenUrl(url.clone()));
        wake.wake();
    });
}
