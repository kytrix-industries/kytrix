use std::{rc::Rc, sync::Arc};

use ahash::AHashMap;
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    color::Color,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::{TextContent, TextEditor},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};
use ui_kit::{
    controls::{Button, ButtonTone, IconButton, TextInput},
    kit::{EmptyState, Icon, IconName, UiContext, wire_click_handler},
    theme::{Appearance, ControlSize, TextRole, Theme},
};

use crate::{
    descriptor::{InstrumentKindFilter, InstrumentRole, WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    pane::gallery::{GalleryAction, GalleryActionQueue},
    registry::WidgetRegistry,
    services::LanguageState,
    status::clear_children,
};

const TWO_COLUMN_BREAKPOINT_PX: f32 = 680.0;

pub(crate) struct GalleryRenderInput<'a> {
    pub registry: &'a WidgetRegistry,
    pub lang: &'a LanguageState,
    pub current_widget: Option<&'a WidgetId>,
    pub query: &'a str,
    pub category_filter: Option<WidgetCategory>,
    pub available_width: f32,
}

pub(crate) fn category_accent(theme: &Theme, category: WidgetCategory) -> (Color, Color) {
    let p = &theme.palette;
    let soft_alpha = match theme.config.appearance {
        Appearance::Dark => 0.075,
        Appearance::Light => 0.11,
    };
    match category {
        WidgetCategory::Market => (p.market_up, p.market_up_soft),
        WidgetCategory::Derivatives => (p.info, p.info_soft),
        WidgetCategory::Macro => (p.warning, p.warning_soft),
        WidgetCategory::Wallets => (
            p.chart_series[2],
            p.chart_series[2].with_opacity(soft_alpha),
        ),
        WidgetCategory::Intelligence => (
            p.chart_series[3],
            p.chart_series[3].with_opacity(soft_alpha),
        ),
    }
}

pub(crate) struct GalleryView {
    header_slot: NodeId,
    filter_slot: NodeId,
    body_viewport: NodeId,
    body_content: NodeId,
    count_text: Option<NodeId>,
    clear_button: Option<NodeId>,
    clear_button_layout: Option<Arc<LayoutStyle>>,
    pub search_text_node: Option<NodeId>,
    pub search_placeholder_active: bool,
    pub visible_count: usize,
    pub total_count: usize,
    last_layout_cols: usize,
    hover_styles: AHashMap<NodeId, (Arc<VisualStyle>, Arc<VisualStyle>)>,
}

impl GalleryView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) -> Self {
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let header_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let filter_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let body_outer = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let body_viewport = ctx.mount_box(
            body_outer,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_scroll(),
            VisualStyle::default(),
        );
        ctx.window
            .scroll
            .set_scroll(body_viewport, ScrollAxes::Vertical);
        ctx.set_a11y(
            body_viewport,
            accesskit::Role::ScrollView,
            input.lang.text("widget_gallery.title"),
            None,
        );
        let body_content = ctx.mount_box(
            body_viewport,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(20.0), px(16.0)))
                .gap(px(0.0), px(18.0)),
            VisualStyle::default(),
        );

        let mut view = Self {
            header_slot,
            filter_slot,
            body_viewport,
            body_content,
            count_text: None,
            clear_button: None,
            clear_button_layout: None,
            search_text_node: None,
            search_placeholder_active: input.query.is_empty(),
            visible_count: 0,
            total_count: input.registry.len(),
            last_layout_cols: cols_for_width(input.available_width),
            hover_styles: AHashMap::with_capacity(32),
        };
        view.rebuild_all(ctx, input, actions);
        view
    }

    pub fn rebuild_all(
        &mut self,
        ctx: &mut UiContext<'_>,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) {
        self.total_count = input.registry.len();
        self.hover_styles.clear();
        self.rebuild_body(ctx, input, Rc::clone(&actions));
        self.rebuild_header(ctx, input, Rc::clone(&actions));
        self.rebuild_filter_bar(ctx, input, actions);
    }

    pub fn apply_hover(&self, ctx: &mut UiContext<'_>, node: NodeId, entered: bool) {
        if let Some((base, hover)) = self.hover_styles.get(&node) {
            let style = if entered {
                Arc::clone(hover)
            } else {
                Arc::clone(base)
            };
            let _ = ctx.window.tree.set_visual_style(node, style);
            ctx.window.mark_scene_dirty();
        }
    }

    pub fn sync_search_editor(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        query: &str,
    ) -> Option<SmolStr> {
        let text_node = self.search_text_node?;
        let live = ctx.window.editors.get(&text_node)?.text();
        let live_smol = SmolStr::new(&live);
        if live_smol.is_empty() && !self.search_placeholder_active {
            let ph = lang.text("widget_gallery.search_placeholder");
            let mut content = ctx.window.texts.get(text_node).cloned().unwrap_or_default();
            content.text = ph;
            content.spans.clear();
            content.style_override = Some(
                ctx.theme
                    .text_style(TextRole::Body, ctx.theme.palette.text_muted),
            );
            content.version = content.version.wrapping_add(1);
            ctx.window.texts.set(text_node, content);
            ctx.window.mark_scene_dirty();
            self.search_placeholder_active = true;
        } else if !live_smol.is_empty() && self.search_placeholder_active {
            let mut content = ctx.window.texts.get(text_node).cloned().unwrap_or_default();
            content.text = live_smol.clone();
            content.style_override = Some(
                ctx.theme
                    .text_style(TextRole::Body, ctx.theme.palette.text_primary),
            );
            content.version = content.version.wrapping_add(1);
            ctx.window.texts.set(text_node, content);
            ctx.window.mark_scene_dirty();
            self.search_placeholder_active = false;
        }
        (live_smol.as_str() != query).then_some(live_smol)
    }

    pub fn update_header_counts(&self, ctx: &mut UiContext<'_>, query: &str) {
        if let Some(count_node) = self.count_text {
            let label = format_smolstr!("{} / {}", self.visible_count, self.total_count);
            let mut content = ctx
                .window
                .texts
                .get(count_node)
                .cloned()
                .unwrap_or_default();
            if content.text != label {
                content.text = label;
                content.version = content.version.wrapping_add(1);
                ctx.window.texts.set(count_node, content);
                ctx.window.mark_scene_dirty();
            }
        }
        if let Some(clear_node) = self.clear_button
            && let Some(base_layout) = &self.clear_button_layout
        {
            let target = if query.is_empty() {
                Arc::new(LayoutStyle::default().display_none())
            } else {
                Arc::clone(base_layout)
            };
            let _ = ctx.window.tree.set_layout_style(clear_node, target);
            ctx.window.mark_scene_dirty();
        }
    }

    pub fn maybe_update_columns_for_width(
        &mut self,
        ctx: &mut UiContext<'_>,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) {
        let cols = cols_for_width(input.available_width);
        if cols != self.last_layout_cols {
            self.rebuild_body(ctx, input, actions);
        }
    }

    fn rebuild_header(
        &mut self,
        ctx: &mut UiContext<'_>,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) {
        clear_children(ctx, self.header_slot);
        let p = ctx.theme.palette;
        let lang = input.lang;

        let header = ctx.mount_box(
            self.header_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(16.0), px(10.0)))
                .align_center()
                .justify_between()
                .gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );

        let left = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(10.0), px(0.0))
                .flex_grow(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );

        let icon_well = ctx.mount_box(
            left,
            LayoutStyle::default()
                .size(px(28.0), px(28.0))
                .flex_shrink(0.0)
                .align_center()
                .justify_center(),
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_border(px(1.0), p.accent_border)
                .with_radius(ctx.theme.radius.control),
        );
        Icon::new(IconName::Grid)
            .size(px(14.0))
            .color(p.text_primary)
            .mount(ctx, icon_well);

        let title_col = ctx.mount_box(
            left,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .gap(px(0.0), px(2.0)),
            VisualStyle::default(),
        );

        let title_row = ctx.mount_box(
            title_col,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            title_row,
            lang.text("widget_gallery.title"),
            TextRole::Heading,
            p.text_primary,
            LayoutStyle::default().flex_shrink(0.0),
        );

        let count_pill = ctx.mount_box(
            title_row,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(px(6.0), px(1.0)))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.sunken)
                .with_radius(ctx.theme.radius.micro),
        );
        let count_text = ctx.mount_text(
            count_pill,
            format_smolstr!("{} / {}", self.visible_count, self.total_count),
            TextRole::Numeric,
            p.text_muted,
            LayoutStyle::default(),
        );
        self.count_text = Some(count_text);

        let current_name = input
            .current_widget
            .and_then(|id| input.registry.get(id))
            .map(|r| lang.text(r.descriptor().display_name_key))
            .unwrap_or_else(|| lang.text("widget.empty.title"));
        let subtitle = format_smolstr!(
            "{} · {}{}",
            lang.text("widget_gallery.subtitle"),
            lang.text("widget_gallery.current_prefix"),
            current_name
        );
        ctx.mount_text(
            title_col,
            subtitle,
            TextRole::Micro,
            p.text_muted,
            LayoutStyle::default().width_percent(1.0),
        );

        let right = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let search_wrap = ctx.mount_box(
            right,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        let placeholder = lang.text("widget_gallery.search_placeholder");
        let q_change = Rc::clone(&actions);
        let (_, search_text) = TextInput::new(input.query)
            .placeholder(placeholder.clone())
            .leading_icon(IconName::Search)
            .size(ControlSize::Sm)
            .width(px(250.0))
            .a11y_label(placeholder)
            .mount_with(
                ctx,
                search_wrap,
                move |next| {
                    q_change
                        .borrow_mut()
                        .push(GalleryAction::SearchChanged(next));
                },
                |_| {},
            );
        self.search_text_node = Some(search_text);
        self.search_placeholder_active = input.query.is_empty();

        let q_clear = Rc::clone(&actions);
        let clear_btn = IconButton::new(IconName::Close, lang.text("widget_gallery.clear_filters"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, search_wrap, move || {
                q_clear.borrow_mut().push(GalleryAction::ClearSearch);
            });
        self.clear_button_layout = ctx.window.tree.layout_style(clear_btn).cloned();
        if input.query.is_empty() {
            let _ = ctx
                .window
                .tree
                .set_layout_style(clear_btn, Arc::new(LayoutStyle::default().display_none()));
        }
        self.clear_button = Some(clear_btn);

        let q_cancel = Rc::clone(&actions);
        Button::new(lang.text("widget_gallery.return_to_pane"))
            .tone(ButtonTone::Glass)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Close)
            .mount_with(ctx, right, move || {
                q_cancel.borrow_mut().push(GalleryAction::Cancel);
            });

        ctx.mount_box(
            self.header_slot,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
    }

    pub fn rebuild_filter_bar(
        &mut self,
        ctx: &mut UiContext<'_>,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) {
        clear_children(ctx, self.filter_slot);
        let p = ctx.theme.palette;

        let bar = ctx.mount_box(
            self.filter_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(16.0), px(7.0)))
                .gap(px(6.0), px(0.0))
                .align_center()
                .overflow_hidden(),
            VisualStyle::default().with_background(p.sunken),
        );
        ctx.window.scroll.set_scroll(bar, ScrollAxes::Horizontal);

        let all_label = format_smolstr!(
            "{} ({})",
            input.lang.text("widget_gallery.all_sections"),
            input.registry.len()
        );
        self.mount_filter_pill(
            ctx,
            bar,
            FilterPillSpec {
                dot_color: None,
                label: all_label,
                active: input.category_filter.is_none(),
                target_category: None,
            },
            Rc::clone(&actions),
        );

        for cat in WidgetCategory::ALL {
            let count = input.registry.by_category(cat).len();
            if count == 0 {
                continue;
            }
            let (accent, _) = category_accent(&ctx.theme, cat);
            let active = input.category_filter == Some(cat);
            let label = format_smolstr!("{} ({})", input.lang.text(cat.label_key()), count);
            self.mount_filter_pill(
                ctx,
                bar,
                FilterPillSpec {
                    dot_color: Some(accent),
                    label,
                    active,
                    target_category: Some(cat),
                },
                Rc::clone(&actions),
            );
        }

        ctx.mount_box(
            self.filter_slot,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
    }

    pub fn rebuild_body(
        &mut self,
        ctx: &mut UiContext<'_>,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) {
        clear_children(ctx, self.body_content);
        if let Some(scroll_state) = ctx.window.scroll.get_mut(self.body_viewport) {
            scroll_state.offset = LogicalPoint::ZERO;
            scroll_state.inertia.active_x = false;
            scroll_state.inertia.active_y = false;
        }
        let q = input.query.trim().to_lowercase();
        let cols = cols_for_width(input.available_width);
        self.last_layout_cols = cols;

        let mut sections: Vec<(WidgetCategory, Vec<&WidgetDescriptor>)> = Vec::with_capacity(5);
        let mut visible_total = 0usize;

        for cat in WidgetCategory::ALL {
            if input.category_filter.is_some_and(|filter| filter != cat) {
                continue;
            }
            let cat_title_lower = input.lang.text(cat.label_key()).to_lowercase();

            let matched: Vec<&WidgetDescriptor> = input
                .registry
                .by_category(cat)
                .into_iter()
                .filter(|desc| {
                    if q.is_empty() {
                        return true;
                    }
                    let name = input.lang.text(desc.display_name_key).to_lowercase();
                    let description = desc
                        .description_key
                        .map(|k| input.lang.text(k).to_lowercase())
                        .unwrap_or_default();
                    let id = desc.id.as_str().to_lowercase();
                    name.contains(&q)
                        || description.contains(&q)
                        || id.contains(&q)
                        || cat_title_lower.contains(&q)
                })
                .collect();

            if !matched.is_empty() {
                visible_total += matched.len();
                sections.push((cat, matched));
            }
        }

        self.visible_count = visible_total;
        self.update_header_counts(ctx, input.query);

        if sections.is_empty() {
            let empty_host = ctx.mount_box(
                self.body_content,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .height(px(260.0))
                    .align_center()
                    .justify_center(),
                VisualStyle::default(),
            );
            let empty_box = EmptyState::new(input.lang.text("widget_gallery.no_matches"))
                .description(input.lang.text("widget_gallery.no_matches_hint"))
                .icon(Some(IconName::Search))
                .mount(ctx, empty_host);
            let q_reset = Rc::clone(&actions);
            Button::new(input.lang.text("widget_gallery.clear_filters"))
                .tone(ButtonTone::Glass)
                .size(ControlSize::Sm)
                .mount_with(ctx, empty_box, move || {
                    q_reset.borrow_mut().push(GalleryAction::ClearSearch);
                    q_reset
                        .borrow_mut()
                        .push(GalleryAction::SelectCategory(None));
                });
            return;
        }

        let p = ctx.theme.palette;
        for (sec_idx, (cat, descriptors)) in sections.into_iter().enumerate() {
            if sec_idx > 0 {
                ctx.mount_box(
                    self.body_content,
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .height(px(1.0))
                        .flex_shrink(0.0),
                    VisualStyle::default().with_background(p.divider),
                );
            }

            let section = ctx.mount_box(
                self.body_content,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(10.0)),
                VisualStyle::default(),
            );

            let (accent, accent_soft) = category_accent(&ctx.theme, cat);
            let heading_col = ctx.mount_box(
                section,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(3.0)),
                VisualStyle::default(),
            );
            let heading_row = ctx.mount_box(
                heading_col,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(8.0), px(0.0)),
                VisualStyle::default(),
            );
            ctx.mount_box(
                heading_row,
                LayoutStyle::default()
                    .size(px(7.0), px(7.0))
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(accent)
                    .with_radius(px(3.5)),
            );
            ctx.mount_text(
                heading_row,
                input.lang.text(cat.label_key()),
                TextRole::PanelTitle,
                p.text_primary,
                LayoutStyle::default().flex_shrink(0.0),
            );
            ctx.mount_text(
                heading_row,
                format_smolstr!("{}", descriptors.len()),
                TextRole::Numeric,
                p.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
            ctx.mount_text(
                heading_col,
                input.lang.text(cat.description_key()),
                TextRole::Meta,
                p.text_secondary,
                LayoutStyle::default().width_percent(1.0),
            );

            let grid = ctx.mount_box(
                section,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(10.0)),
                VisualStyle::default(),
            );

            for chunk in descriptors.chunks(cols) {
                let row = ctx.mount_box(
                    grid,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .gap(px(10.0), px(0.0)),
                    VisualStyle::default(),
                );
                for desc in chunk {
                    let is_current = input.current_widget.is_some_and(|cid| cid == &desc.id);
                    self.mount_widget_card(
                        ctx,
                        row,
                        WidgetCardSpec {
                            desc,
                            lang: input.lang,
                            is_current,
                            accent,
                            accent_soft,
                        },
                        Rc::clone(&actions),
                    );
                }
                if chunk.len() < cols {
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
        }
    }

    pub fn clear_search_in_place(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        if let Some(text_node) = self.search_text_node {
            ctx.window
                .editors
                .insert(text_node, TextEditor::with_text("", false));
            let ph = lang.text("widget_gallery.search_placeholder");
            let mut content = ctx
                .window
                .texts
                .get(text_node)
                .cloned()
                .unwrap_or_else(|| TextContent::plain(ph.clone()));
            content.text = ph;
            content.spans.clear();
            content.style_override = Some(
                ctx.theme
                    .text_style(TextRole::Body, ctx.theme.palette.text_muted),
            );
            content.version = content.version.wrapping_add(1);
            ctx.window.texts.set(text_node, content);
            self.search_placeholder_active = true;
            ctx.window.mark_scene_dirty();
        }
    }

    fn mount_filter_pill(
        &mut self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        spec: FilterPillSpec,
        actions: GalleryActionQueue,
    ) {
        let p = ctx.theme.palette;
        let base_visual = if spec.active {
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_border(px(1.0), p.accent_border)
                .with_radius(ctx.theme.radius.control)
        } else {
            VisualStyle::default()
                .with_border(px(1.0), Color::TRANSPARENT)
                .with_radius(ctx.theme.radius.control)
        };
        let hover_visual = if spec.active {
            base_visual.clone()
        } else {
            VisualStyle::default()
                .with_background(p.hover_veil)
                .with_border(px(1.0), p.divider)
                .with_radius(ctx.theme.radius.control)
        };

        let pill = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .height(px(24.0))
                .padding(LogicalEdges::xy(px(10.0), px(0.0)))
                .align_center()
                .gap(px(6.0), px(0.0)),
            base_visual.clone(),
        );
        ctx.set_cursor(pill, Cursor::Pointer);
        ctx.set_focusable(pill, FocusPolicy::TabStop);
        ctx.set_a11y(pill, accesskit::Role::Button, spec.label.clone(), None);

        if let Some(color) = spec.dot_color {
            ctx.mount_box(
                pill,
                LayoutStyle::default()
                    .size(px(6.0), px(6.0))
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(color)
                    .with_radius(px(3.0)),
            );
        }

        ctx.mount_text(
            pill,
            spec.label,
            TextRole::Meta,
            if spec.active {
                p.text_primary
            } else {
                p.text_secondary
            },
            LayoutStyle::default().flex_shrink(0.0),
        );

        let next_filter = if spec.active {
            None
        } else {
            spec.target_category
        };
        let q_click = Rc::clone(&actions);
        wire_click_handler(ctx, pill, false, move || {
            q_click
                .borrow_mut()
                .push(GalleryAction::SelectCategory(next_filter));
        });
        self.register_hover(ctx, pill, base_visual, hover_visual, actions);
    }

    fn mount_widget_card(
        &mut self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        spec: WidgetCardSpec<'_>,
        actions: GalleryActionQueue,
    ) {
        let desc = spec.desc;
        let lang = spec.lang;
        let is_current = spec.is_current;
        let accent = spec.accent;
        let accent_soft = spec.accent_soft;
        let p = ctx.theme.palette;
        let base_visual = if is_current {
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_border(px(1.0), p.accent_border)
                .with_radius(ctx.theme.radius.panel)
        } else {
            VisualStyle::default()
                .with_background(p.glass_raised)
                .with_border(px(1.0), p.control_rim.base_hairline)
                .with_rim(p.control_rim)
                .with_radius(ctx.theme.radius.panel)
        };
        let hover_visual = VisualStyle::default()
            .with_background(if is_current {
                p.accent_soft
            } else {
                p.glass_overlay
            })
            .with_border(px(1.0), p.accent_border)
            .with_rim(p.control_rim)
            .with_radius(ctx.theme.radius.panel);

        let card = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(74.0))
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(12.0), px(0.0))
                .overflow_hidden(),
            base_visual.clone(),
        );
        let name = lang.text(desc.display_name_key);
        let description = desc
            .description_key
            .map(|k| lang.text(k))
            .unwrap_or_default();

        ctx.set_cursor(card, Cursor::Pointer);
        ctx.set_focusable(card, FocusPolicy::TabStop);
        ctx.set_a11y(
            card,
            accesskit::Role::Button,
            name.clone(),
            (!description.is_empty()).then_some(description.clone()),
        );

        let icon_well = ctx.mount_box(
            card,
            LayoutStyle::default()
                .size(px(36.0), px(36.0))
                .flex_shrink(0.0)
                .align_center()
                .justify_center(),
            VisualStyle::default()
                .with_background(accent_soft)
                .with_radius(ctx.theme.radius.control),
        );
        Icon::new(desc.icon)
            .size(px(16.0))
            .color(accent)
            .mount(ctx, icon_well);

        let text_col = ctx.mount_box(
            card,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(0.0), px(4.0)),
            VisualStyle::default(),
        );

        let top_row = ctx.mount_box(
            text_col,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        let badges_row = ctx.mount_box(
            top_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.mount_text(
            badges_row,
            name,
            TextRole::PanelTitle,
            p.text_primary,
            LayoutStyle::default().flex_shrink(0.0),
        );

        if is_current {
            let pill = ctx.mount_box(
                badges_row,
                LayoutStyle::default()
                    .padding(LogicalEdges::xy(px(6.0), px(1.0)))
                    .align_center()
                    .justify_center()
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_radius(ctx.theme.radius.micro),
            );
            ctx.mount_text(
                pill,
                lang.text("widget_gallery.in_use"),
                TextRole::Micro,
                p.on_accent,
                LayoutStyle::default(),
            );
        }

        match desc.instrument_role {
            InstrumentRole::TabbedFollow(spec) => {
                let (text, bg, fg) =
                    if matches!(spec.kind_filter, InstrumentKindFilter::PerpetualOnly) {
                        (lang.text("widget_gallery.role_perp"), p.info_soft, p.info)
                    } else {
                        (
                            lang.text("widget_gallery.role_tabbed"),
                            p.sunken,
                            p.text_muted,
                        )
                    };
                mount_role_badge(ctx, badges_row, text, bg, fg);
            }
            InstrumentRole::PublishAndHighlight(_) => {
                mount_role_badge(
                    ctx,
                    badges_row,
                    lang.text("widget_gallery.role_publish"),
                    p.market_up_soft,
                    p.market_up,
                );
            }
            InstrumentRole::None => {}
        }

        Icon::new(IconName::ChevronRight)
            .size(px(12.0))
            .color(p.text_muted)
            .mount(ctx, top_row);

        if !description.is_empty() {
            ctx.mount_text(
                text_col,
                description,
                TextRole::Meta,
                p.text_secondary,
                LayoutStyle::default().width_percent(1.0),
            );
        }

        let wid = desc.id.clone();
        let q_pick = Rc::clone(&actions);
        wire_click_handler(ctx, card, false, move || {
            q_pick
                .borrow_mut()
                .push(GalleryAction::PickWidget(wid.clone()));
        });
        self.register_hover(ctx, card, base_visual, hover_visual, actions);
    }

    fn register_hover(
        &mut self,
        ctx: &mut UiContext<'_>,
        node: NodeId,
        base: VisualStyle,
        hover: VisualStyle,
        actions: GalleryActionQueue,
    ) {
        self.hover_styles
            .insert(node, (Arc::new(base), Arc::new(hover)));
        ctx.window
            .interaction
            .on_event(node, EventPhase::Target, move |ev| match ev.event {
                RoutedEvent::PointerEnter { .. } => {
                    actions.borrow_mut().push(GalleryAction::HoverNode {
                        node,
                        entered: true,
                    });
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave => {
                    actions.borrow_mut().push(GalleryAction::HoverNode {
                        node,
                        entered: false,
                    });
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });
    }
}

struct FilterPillSpec {
    dot_color: Option<Color>,
    label: SmolStr,
    active: bool,
    target_category: Option<WidgetCategory>,
}

struct WidgetCardSpec<'a> {
    desc: &'a WidgetDescriptor,
    lang: &'a LanguageState,
    is_current: bool,
    accent: Color,
    accent_soft: Color,
}

fn cols_for_width(width: f32) -> usize {
    if width < TWO_COLUMN_BREAKPOINT_PX {
        1
    } else {
        2
    }
}

fn mount_role_badge(ctx: &mut UiContext<'_>, parent: NodeId, label: SmolStr, bg: Color, fg: Color) {
    let badge = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .padding(LogicalEdges::xy(px(5.0), px(1.0)))
            .align_center()
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(bg)
            .with_radius(ctx.theme.radius.micro),
    );
    ctx.mount_text(badge, label, TextRole::Micro, fg, LayoutStyle::default());
}
