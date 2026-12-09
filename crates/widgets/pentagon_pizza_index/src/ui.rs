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

use crate::model::{DefconLevel, PentagonPizzaReading, format_timestamp, format_utc_offset};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiAction {
    Refresh,
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

#[derive(Clone, Copy, Debug)]
pub struct ToolbarHandles {
    pub countdown_pill: Option<NodeId>,
    pub countdown_text: Option<NodeId>,
}

pub fn severity_color(level: DefconLevel, theme: &Theme) -> Color {
    let dark = matches!(theme.config.appearance, Appearance::Dark);
    match level {
        DefconLevel::FadeOut => {
            if dark {
                Color::hex(0x34E0A1)
            } else {
                Color::hex(0x067A54)
            }
        }
        DefconLevel::DoubleTake => theme.palette.info,
        DefconLevel::RoundHouse => theme.palette.warning,
        DefconLevel::FastPace => {
            if dark {
                Color::hex(0xF97316)
            } else {
                Color::hex(0xC2410C)
            }
        }
        DefconLevel::ExerciseTerm => theme.palette.danger,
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
        lang.text("widget.pentagon_pizza_index.refresh_now"),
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

pub fn render_body(
    ctx: &mut UiContext<'_>,
    body_slot: NodeId,
    reading: Option<PentagonPizzaReading>,
    animate_from: Option<DefconLevel>,
    time_zone: UtcOffset,
    lang: &LanguageState,
) {
    clear_children_and_layout_cache(ctx, body_slot);

    let palette = ctx.theme.palette;
    let surface_bg = blend_over(palette.glass_panel, palette.canvas);
    let root = ctx.mount_box(
        body_slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .align_center()
            .justify_center()
            .padding(LogicalEdges::all(px(14.0)))
            .overflow_hidden(),
        VisualStyle::default().with_background(surface_bg),
    );

    let Some(reading) = reading else {
        clear_subtree_layout_cache(ctx, body_slot);
        return;
    };

    let accent = severity_color(reading.level, &ctx.theme);
    let dark = matches!(ctx.theme.config.appearance, Appearance::Dark);
    let tint_alpha = if dark { 0.055 } else { 0.065 };
    let border_alpha = if dark { 0.34 } else { 0.38 };
    let card_bg = blend_over(accent.with_opacity(tint_alpha), palette.sunken);

    let card = ctx.mount_box(
        root,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .max_size(px(520.0), px(10_000.0))
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(card_bg)
            .with_radius(ctx.theme.radius.panel)
            .with_border(px(1.0), accent.with_opacity(border_alpha)),
    );
    let defcon_code = format_smolstr!("DEFCON {}", reading.level.number());
    ctx.set_a11y(
        card,
        accesskit::Role::Region,
        lang.text("widget.names.pentagon_pizza_index"),
        Some(defcon_code.clone()),
    );

    let accent_bar = ctx.mount_box(
        card,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(4.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(accent),
    );
    if let Some(previous) = animate_from
        && previous != reading.level
    {
        let from_color = severity_color(previous, &ctx.theme);
        ctx.animate_fill(accent_bar, from_color, accent, 0.32);
    }

    let inner = ctx.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(16.0), px(14.0)))
            .gap(px(0.0), px(10.0)),
        VisualStyle::default(),
    );

    mount_header_row(ctx, inner, reading.level, defcon_code, accent, lang);
    mount_hero_section(ctx, inner, reading.level, accent, lang);
    mount_severity_ladder(ctx, inner, reading.level, accent);
    Separator::horizontal().mount(ctx, inner);
    mount_footer_metrics(ctx, inner, reading, time_zone, lang);

    clear_subtree_layout_cache(ctx, body_slot);
}

fn mount_header_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    level: DefconLevel,
    defcon_code: SmolStr,
    accent: Color,
    lang: &LanguageState,
) {
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );

    let badge = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .height(px(22.0))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .align_center()
            .gap(px(6.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(accent.with_opacity(0.14))
            .with_radius(ctx.theme.radius.control)
            .with_border(px(1.0), accent.with_opacity(0.45)),
    );

    let mut beacon = ChartContent::default();
    beacon.layers.push(ChartLayer::Discs(vec![
        DiscInstance::new(LogicalPoint::new(px(4.0), px(4.0)), 2.8, accent).with_glow(
            ctx.theme.palette.glow.beacon_width * 0.65,
            ctx.theme.palette.glow.beacon_alpha,
        ),
    ]));
    ctx.mount_chart(
        badge,
        beacon,
        LayoutStyle::default()
            .size(px(8.0), px(8.0))
            .flex_shrink(0.0),
    );

    let mut badge_style = TextStyle::default()
        .with_size(px(11.0))
        .with_weight(700)
        .with_color(accent)
        .with_tabular_nums(true)
        .with_wrap(TextWrap::NoWrap);
    badge_style.font_family = SmolStr::new_static("monospace");
    ctx.mount_text_styled(
        badge,
        defcon_code,
        badge_style,
        LayoutStyle::default().flex_shrink(0.0),
    );

    let mut level_style = ctx.theme.text_style(TextRole::Label, accent);
    level_style.font_weight = 600;
    level_style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(
        row,
        level.localized_level_label(lang),
        level_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
}

fn mount_hero_section(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    level: DefconLevel,
    accent: Color,
    lang: &LanguageState,
) {
    let hero = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), px(4.0)),
        VisualStyle::default(),
    );

    let mut title_style = TextStyle::default()
        .with_size(px(20.0))
        .with_weight(700)
        .with_color(accent)
        .with_wrap(TextWrap::Word);
    title_style.line_height = 1.25;
    ctx.mount_text_styled(
        hero,
        level.localized_title(lang),
        title_style,
        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
    );

    let mut desc_style = ctx
        .theme
        .text_style(TextRole::Meta, ctx.theme.palette.text_secondary);
    desc_style.wrap = TextWrap::Word;
    ctx.mount_text_styled(
        hero,
        lang.text("widget.descriptions.pentagon_pizza_index"),
        desc_style,
        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
    );
}

fn mount_severity_ladder(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    active_level: DefconLevel,
    accent: Color,
) {
    let ladder = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .gap(px(6.0), px(0.0)),
        VisualStyle::default(),
    );
    ctx.set_a11y(
        ladder,
        accesskit::Role::ProgressIndicator,
        SmolStr::new_static("DEFCON"),
        Some(format_smolstr!("DEFCON {}", active_level.number())),
    );

    let active_step = active_level.severity_step();
    let palette = ctx.theme.palette;

    for rung in DefconLevel::ALL {
        let reached = rung.severity_step() <= active_step;
        let is_current = rung == active_level;

        let col = ctx.mount_box(
            ladder,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(px(0.0), px(4.0)),
            VisualStyle::default(),
        );

        let bar_visual = if is_current {
            VisualStyle::default()
                .with_background(accent)
                .with_radius(px(4.0))
                .with_border(px(1.0), palette.text_primary.with_opacity(0.35))
        } else if reached {
            VisualStyle::default()
                .with_background(accent.with_opacity(0.55))
                .with_radius(px(4.0))
        } else {
            VisualStyle::default()
                .with_background(palette.divider)
                .with_radius(px(4.0))
        };

        ctx.mount_box(
            col,
            LayoutStyle::default().width_percent(1.0).height(px(8.0)),
            bar_visual,
        );

        let label_color = if is_current {
            accent
        } else if reached {
            palette.text_secondary
        } else {
            palette.text_dim
        };
        let mut label_style = ctx.theme.text_style(TextRole::Micro, label_color);
        label_style.font_weight = if is_current { 700 } else { 500 };
        label_style.align = TextAlign::Center;
        label_style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(
            col,
            format_smolstr!("{}", rung.number()),
            label_style,
            LayoutStyle::default().flex_shrink(0.0),
        );
    }
}

fn mount_footer_metrics(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    reading: PentagonPizzaReading,
    time_zone: UtcOffset,
    lang: &LanguageState,
) {
    let palette = ctx.theme.palette;
    let footer = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), px(6.0)),
        VisualStyle::default(),
    );

    let observed_row = ctx.mount_box(
        footer,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );
    let observed_text = t_smol!(
        lang.translate(),
        "widget.pentagon_pizza_index.observed_at",
        time = format_timestamp(reading.observed_at, time_zone)
    );
    let mut observed_style = ctx
        .theme
        .text_style(TextRole::Micro, palette.text_secondary);
    observed_style.wrap = TextWrap::NoWrap;
    observed_style.overflow = TextOverflow::Ellipsis;
    observed_style.max_lines = Some(1);
    ctx.mount_text_styled(
        observed_row,
        observed_text,
        observed_style,
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    );
    Badge::new(format_utc_offset(time_zone))
        .tone(BadgeTone::Neutral)
        .mount(ctx, observed_row);

    let meta_row = ctx.mount_box(
        footer,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );
    let left_meta = if reading.published_at > 0 {
        format_smolstr!(
            "{} · {}",
            lang.text("common.time"),
            format_timestamp(reading.published_at, time_zone)
        )
    } else {
        format_smolstr!("{}/5", reading.level.severity_step())
    };
    let mut meta_style = ctx.theme.text_style(TextRole::Micro, palette.text_muted);
    meta_style.wrap = TextWrap::NoWrap;
    meta_style.overflow = TextOverflow::Ellipsis;
    meta_style.max_lines = Some(1);
    ctx.mount_text_styled(
        meta_row,
        left_meta,
        meta_style,
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
    );

    let mut code_style = ctx.theme.text_style(TextRole::Micro, palette.text_dim);
    code_style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(
        meta_row,
        SmolStr::new_static(reading.level.codename()),
        code_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
}
