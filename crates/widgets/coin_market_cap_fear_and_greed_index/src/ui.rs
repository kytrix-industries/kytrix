use std::{cell::RefCell, rc::Rc};

use i18n::t_smol;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui_core::{
    chart::{ChartContent, ChartLayer, DiscInstance},
    color::Color,
    math::{LogicalEdges, LogicalPoint, px},
    platform::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::{TextAlign, TextOverflow, TextStyle, TextWrap},
    tree::{DirtyFlags, NodeId},
};
use ui_kit::prelude::*;
use widget::services::LanguageState;

use crate::model::{
    FearAndGreedPoint, FearAndGreedSnapshot, MISSING_VALUE, SentimentLevel,
    format_observed_timestamp, format_point_date, format_utc_offset,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiAction {
    Refresh,
    ToggleHistoryInfo,
    ToggleYearlyInfo,
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InfoExpansion {
    pub history: bool,
    pub yearly: bool,
}

pub struct BodyRenderArgs<'a> {
    pub snapshot: Option<&'a FearAndGreedSnapshot>,
    pub animate_from: Option<SentimentLevel>,
    pub info: InfoExpansion,
    pub time_zone: UtcOffset,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

struct SectionHeaderArgs<'a> {
    title: SmolStr,
    info_text: SmolStr,
    expanded: bool,
    toggle_action: UiAction,
    actions: &'a UiActionQueue,
    dispatcher: &'a Dispatcher,
}

pub fn band_colors(theme: &Theme) -> [Color; 5] {
    if matches!(theme.config.appearance, Appearance::Dark) {
        [
            theme.palette.danger,
            Color::hex(0xF97316),
            theme.palette.warning,
            Color::hex(0x84CC16),
            Color::hex(0x34E0A1),
        ]
    } else {
        [
            theme.palette.danger,
            Color::hex(0xC2410C),
            theme.palette.warning,
            Color::hex(0x4D7C0F),
            Color::hex(0x067A54),
        ]
    }
}

pub fn sentiment_color(level: SentimentLevel, theme: &Theme) -> Color {
    band_colors(theme)[level.index()]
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

fn invalidate_ancestors_layout(ctx: &mut UiContext<'_>, start: NodeId) {
    let mut cursor = Some(start);
    while let Some(node) = cursor {
        ctx.window.layout.clear_cache(node);
        cursor = ctx.window.tree.parent(node);
    }
    let root = ctx.window.tree.root();
    ctx.window.tree.mark_dirty(root, DirtyFlags::LAYOUT);
}

pub fn render_toolbar(
    ctx: &mut UiContext<'_>,
    toolbar_slot: NodeId,
    refresh_disabled: bool,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) {
    clear_children_and_layout_cache(ctx, toolbar_slot);

    let action_queue = Rc::clone(actions);
    let wake = dispatcher.clone();
    IconButton::new(
        IconName::Refresh,
        lang.text("widget.coin_market_cap_fear_and_greed_index.refresh"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .disabled(refresh_disabled)
    .mount_with(ctx, toolbar_slot, move || {
        action_queue.borrow_mut().push(UiAction::Refresh);
        wake.wake();
    });

    clear_subtree_layout_cache(ctx, toolbar_slot);
}

pub fn render_body(ctx: &mut UiContext<'_>, body_slot: NodeId, args: BodyRenderArgs<'_>) {
    clear_children_and_layout_cache(ctx, body_slot);

    let palette = ctx.theme.palette;
    let surface_bg = blend_over(palette.glass_panel, palette.canvas);
    let root = ctx.mount_box(
        body_slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_background(surface_bg),
    );

    let Some(snapshot) = args.snapshot else {
        clear_subtree_layout_cache(ctx, body_slot);
        return;
    };

    if snapshot.is_empty() {
        let empty = EmptyState::new(args.lang.text("common.no_data"))
            .icon(Some(IconName::Info))
            .mount(ctx, root);
        ctx.set_a11y(
            empty,
            accesskit::Role::Status,
            args.lang.text("common.no_data"),
            None,
        );
        clear_subtree_layout_cache(ctx, body_slot);
        return;
    }

    let scroll = ScrollArea {
        layout: LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0)),
        show_scrollbar: false,
        ..ScrollArea::new()
    };
    let (_, viewport) = scroll.mount(ctx, root);

    let wrap = ctx.mount_box(
        viewport,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .align_center()
            .padding(LogicalEdges::all(px(12.0)))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let colors = band_colors(&ctx.theme);
    let level = snapshot.current_level();
    let accent = colors[level.index()];
    let level_label = level.localized_label(args.lang);
    let dark = matches!(ctx.theme.config.appearance, Appearance::Dark);
    let tint_alpha = if dark { 0.012 } else { 0.025 };
    let border_alpha = if dark { 0.28 } else { 0.34 };
    let card_bg = blend_over(accent.with_opacity(tint_alpha), palette.sunken);

    let card = ctx.mount_box(
        wrap,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .max_size(px(460.0), px(10_000.0))
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(card_bg)
            .with_radius(ctx.theme.radius.panel)
            .with_border(px(1.0), accent.with_opacity(border_alpha)),
    );
    let summary_value = format_smolstr!("{}/100 {}", snapshot.current, level_label);
    ctx.set_a11y(
        card,
        accesskit::Role::Region,
        args.lang
            .text("widget.names.coin_market_cap_fear_and_greed_index"),
        Some(summary_value.clone()),
    );

    let accent_bar = ctx.mount_box(
        card,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(3.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(accent),
    );
    if let Some(previous) = args.animate_from
        && previous != level
    {
        let from_color = colors[previous.index()];
        ctx.animate_fill(accent_bar, from_color, accent, 0.32);
    }

    let inner = ctx.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(14.0), px(12.0)))
            .gap(px(0.0), px(10.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    mount_gauge_hero(
        ctx,
        inner,
        snapshot.current,
        &level_label,
        &summary_value,
        colors,
        args.lang,
    );

    Separator::horizontal().mount(ctx, inner);

    mount_history_section(ctx, inner, snapshot, colors, &args);

    Separator::horizontal().mount(ctx, inner);

    mount_yearly_section(ctx, inner, snapshot, colors, &args);

    Separator::horizontal().mount(ctx, inner);

    mount_footer(ctx, inner, snapshot.collected_at, args.time_zone, args.lang);

    clear_subtree_layout_cache(ctx, body_slot);
}

fn mount_gauge_hero(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    score: u8,
    level_label: &SmolStr,
    summary_value: &SmolStr,
    colors: [Color; 5],
    lang: &LanguageState,
) {
    let level = SentimentLevel::from_score(score);
    let accent = colors[level.index()];
    let hero = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .align_center()
            .gap(px(0.0), px(6.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let gauge_host =
        ArcGauge::new(score, level_label.clone(), px(228.0), px(124.0), colors).mount(ctx, hero);
    ctx.set_a11y(
        gauge_host,
        accesskit::Role::Meter,
        lang.text("widget.names.coin_market_cap_fear_and_greed_index"),
        Some(summary_value.clone()),
    );

    let pill = ctx.mount_box(
        hero,
        LayoutStyle::default()
            .row()
            .height(px(22.0))
            .padding(LogicalEdges::xy(px(10.0), px(0.0)))
            .align_center()
            .gap(px(6.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(accent.with_opacity(0.14))
            .with_radius(ctx.theme.radius.pill)
            .with_border(px(1.0), accent.with_opacity(0.45)),
    );
    ctx.set_a11y(
        pill,
        accesskit::Role::Status,
        level_label.clone(),
        Some(format_smolstr!("{score}/100")),
    );

    let mut beacon = ChartContent::default();
    beacon.layers.push(ChartLayer::Discs(vec![
        DiscInstance::new(LogicalPoint::new(px(4.0), px(4.0)), 2.6, accent).with_glow(
            ctx.theme.palette.glow.beacon_width * 0.65,
            ctx.theme.palette.glow.beacon_alpha,
        ),
    ]));
    ctx.mount_chart(
        pill,
        beacon,
        LayoutStyle::default()
            .size(px(8.0), px(8.0))
            .flex_shrink(0.0),
    );

    let mut pill_style = TextStyle::default()
        .with_size(px(11.0))
        .with_weight(600)
        .with_color(accent)
        .with_tabular_nums(true)
        .with_wrap(TextWrap::NoWrap);
    pill_style.font_family = SmolStr::new_static("monospace");
    ctx.mount_text_styled(
        pill,
        format_smolstr!("{score}/100 · {}", level.range_label()),
        pill_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
}

fn mount_section_header(ctx: &mut UiContext<'_>, parent: NodeId, args: SectionHeaderArgs<'_>) {
    let header = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(6.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let mut title_style = ctx
        .theme
        .text_style(TextRole::Label, ctx.theme.palette.text_muted);
    title_style.font_weight = 600;
    title_style.wrap = TextWrap::NoWrap;
    title_style.overflow = TextOverflow::Ellipsis;
    title_style.max_lines = Some(1);
    ctx.mount_text_styled(
        header,
        args.title.clone(),
        title_style,
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    );

    let queue = Rc::clone(args.actions);
    let wake = args.dispatcher.clone();
    let toggle = args.toggle_action;
    IconButton::new(IconName::Info, args.title)
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .active(args.expanded)
        .mount_with(ctx, header, move || {
            queue.borrow_mut().push(toggle);
            wake.wake();
        });

    if args.expanded {
        let note = SunkenBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(px(8.0), px(6.0)))
                    .flex_shrink(0.0),
            )
            .mount(ctx, parent);
        let mut note_style = ctx
            .theme
            .text_style(TextRole::Meta, ctx.theme.palette.text_secondary);
        note_style.wrap = TextWrap::Word;
        ctx.mount_text_styled(
            note,
            args.info_text,
            note_style,
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
    }
}

fn mount_history_section(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    snapshot: &FearAndGreedSnapshot,
    colors: [Color; 5],
    args: &BodyRenderArgs<'_>,
) {
    let section = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), px(4.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    mount_section_header(
        ctx,
        section,
        SectionHeaderArgs {
            title: args
                .lang
                .text("widget.coin_market_cap_fear_and_greed_index.title"),
            info_text: args
                .lang
                .text("widget.coin_market_cap_fear_and_greed_index.info_history"),
            expanded: args.info.history,
            toggle_action: UiAction::ToggleHistoryInfo,
            actions: args.actions,
            dispatcher: args.dispatcher,
        },
    );

    let rows: [(&'static str, Option<&FearAndGreedPoint>); 4] = [
        (
            "widget.coin_market_cap_fear_and_greed_index.yesterday",
            snapshot.yesterday.as_ref(),
        ),
        (
            "widget.coin_market_cap_fear_and_greed_index.last_week",
            snapshot.last_week.as_ref(),
        ),
        (
            "widget.coin_market_cap_fear_and_greed_index.last_month",
            snapshot.last_month.as_ref(),
        ),
        (
            "widget.coin_market_cap_fear_and_greed_index.last_year",
            snapshot.last_year.as_ref(),
        ),
    ];

    for (idx, (key, point)) in rows.into_iter().enumerate() {
        mount_data_row(
            ctx,
            section,
            args.lang.text(key),
            point,
            colors,
            idx % 2 == 1,
            args.lang,
        );
    }
}

fn mount_yearly_section(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    snapshot: &FearAndGreedSnapshot,
    colors: [Color; 5],
    args: &BodyRenderArgs<'_>,
) {
    let section = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), px(4.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    mount_section_header(
        ctx,
        section,
        SectionHeaderArgs {
            title: args
                .lang
                .text("widget.coin_market_cap_fear_and_greed_index.yearly_extremes"),
            info_text: args
                .lang
                .text("widget.coin_market_cap_fear_and_greed_index.info_yearly"),
            expanded: args.info.yearly,
            toggle_action: UiAction::ToggleYearlyInfo,
            actions: args.actions,
            dispatcher: args.dispatcher,
        },
    );

    let high_date = snapshot.yearly_high.as_ref().map_or_else(
        || SmolStr::new_static(MISSING_VALUE),
        |point| format_point_date(point.date.as_str(), args.time_zone),
    );
    let high_label = t_smol!(
        args.lang.translate(),
        "widget.coin_market_cap_fear_and_greed_index.yearly_high",
        date = high_date
    );
    mount_data_row(
        ctx,
        section,
        high_label,
        snapshot.yearly_high.as_ref(),
        colors,
        false,
        args.lang,
    );

    let low_date = snapshot.yearly_low.as_ref().map_or_else(
        || SmolStr::new_static(MISSING_VALUE),
        |point| format_point_date(point.date.as_str(), args.time_zone),
    );
    let low_label = t_smol!(
        args.lang.translate(),
        "widget.coin_market_cap_fear_and_greed_index.yearly_low",
        date = low_date
    );
    mount_data_row(
        ctx,
        section,
        low_label,
        snapshot.yearly_low.as_ref(),
        colors,
        true,
        args.lang,
    );
}

fn mount_data_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    point: Option<&FearAndGreedPoint>,
    colors: [Color; 5],
    striped: bool,
    lang: &LanguageState,
) {
    let palette = ctx.theme.palette;
    let row_visual = if striped {
        VisualStyle::default()
            .with_background(palette.hover_veil)
            .with_radius(ctx.theme.radius.control)
    } else {
        ctx.theme.surface_visual(SurfaceRole::FlatRow)
    };

    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .min_size(px(0.0), px(24.0))
            .padding(LogicalEdges::xy(px(8.0), px(3.0)))
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0))
            .flex_shrink(0.0),
        row_visual,
    );

    let mut label_style = ctx.theme.text_style(TextRole::Body, palette.text_secondary);
    label_style.wrap = TextWrap::NoWrap;
    label_style.overflow = TextOverflow::Ellipsis;
    label_style.max_lines = Some(1);
    ctx.mount_text_styled(
        row,
        label,
        label_style,
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    );

    let right = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(8.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    if let Some(point) = point {
        let level = point.level();
        let dot_color = colors[level.index()];
        ctx.mount_box(
            right,
            LayoutStyle::default()
                .size(px(7.0), px(7.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(dot_color)
                .with_radius(ctx.theme.radius.pill),
        );

        let mut level_style = ctx.theme.text_style(TextRole::Meta, dot_color);
        level_style.font_weight = 500;
        level_style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(
            right,
            level.localized_label(lang),
            level_style,
            LayoutStyle::default().flex_shrink(0.0),
        );

        let mut score_style = ctx
            .theme
            .text_style(TextRole::Numeric, palette.text_primary);
        score_style.font_weight = 600;
        score_style.align = TextAlign::End;
        score_style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(
            right,
            format_smolstr!("{}", point.score),
            score_style,
            LayoutStyle::default().min_width(px(26.0)).flex_shrink(0.0),
        );
    } else {
        let mut missing_style = ctx.theme.text_style(TextRole::Numeric, palette.text_dim);
        missing_style.align = TextAlign::End;
        missing_style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(
            right,
            SmolStr::new_static(MISSING_VALUE),
            missing_style,
            LayoutStyle::default().min_width(px(26.0)).flex_shrink(0.0),
        );
    }
}

fn mount_footer(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    collected_at: i64,
    time_zone: UtcOffset,
    lang: &LanguageState,
) {
    let palette = ctx.theme.palette;
    let footer = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let time_label = format_smolstr!(
        "{} · {}",
        lang.text("common.time"),
        format_observed_timestamp(collected_at, time_zone)
    );
    let mut time_style = ctx.theme.text_style(TextRole::Micro, palette.text_muted);
    time_style.wrap = TextWrap::NoWrap;
    time_style.overflow = TextOverflow::Ellipsis;
    time_style.max_lines = Some(1);
    ctx.mount_text_styled(
        footer,
        time_label,
        time_style,
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    );

    Badge::new(format_utc_offset(time_zone))
        .tone(BadgeTone::Neutral)
        .mount(ctx, footer);
}
