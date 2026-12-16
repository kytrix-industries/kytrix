use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use ahash::AHashSet;
use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    controls::{
        button::{Button, ButtonTone},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader},
        input::SearchInput,
        overlay::{ModalHandle, ModalPreset, ModalShell},
        virtual_list::{ScrollCallback, VirtualList, VirtualListHandle, VirtualListModel},
    },
    interaction::{EventPhase, Propagation},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
        surface::{ContentBox, EmptyState, Separator},
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    model::{
        FinancialIndexCatalog, FinancialIndexDescriptor, FinancialIndexError, FinancialIndexTopic,
        MAX_SELECTED_INDICES, SelectedFinancialIndex,
    },
    ui::{UiAction, UiActionQueue, clear_children_and_layout_cache, clear_subtree_layout_cache},
};

const CATEGORY_ROW_HEIGHT: f32 = 30.0;
const INDEX_ROW_HEIGHT: f32 = 32.0;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SelectorLimitError {
    Capacity { limit: usize },
    Quota { limit: u32 },
}

impl SelectorLimitError {
    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::Capacity { limit } => t!(
                translate,
                "error.financial_index.selection_capacity",
                limit = limit
            ),
            Self::Quota { limit: 1 } => {
                t!(
                    translate,
                    "error.financial_index.index_limit_one",
                    limit = 1
                )
            }
            Self::Quota { limit } => {
                t!(
                    translate,
                    "error.financial_index.index_limit",
                    limit = limit
                )
            }
        }
    }
}

pub enum SelectorManifestState {
    Loading,
    Ready(FinancialIndexCatalog),
    Failed(FinancialIndexError),
}

struct SelectorRenderEnv<'a> {
    actions: &'a UiActionQueue,
    dispatcher: &'a Dispatcher,
    lang: &'a LanguageState,
}

struct MountedDialog {
    handle: ModalHandle,
    search_text_node: Option<NodeId>,
    shell_ready: bool,
    ignore_dismiss: Rc<Cell<bool>>,
}

pub struct IndexSelector {
    selected: AHashSet<FinancialIndexTopic>,
    manifest: SelectorManifestState,
    active_category: Option<SmolStr>,
    filter_query: SmolStr,
    limit: Option<u32>,
    selection_error: Option<SelectorLimitError>,
    category_scroll_y: f32,
    list_scroll_y: f32,
    category_list_handle: Option<VirtualListHandle>,
    index_list_handle: Option<VirtualListHandle>,
    mounted: Option<MountedDialog>,
    shell_dirty: bool,
    body_dirty: bool,
    category_list_dirty: bool,
    index_list_dirty: bool,
}

impl IndexSelector {
    pub fn new(
        current: &[SelectedFinancialIndex],
        limit: Option<u32>,
        service_available: bool,
    ) -> Self {
        let mut selected = AHashSet::with_capacity(current.len());
        for item in current {
            selected.insert(item.topic.clone());
        }
        let manifest = if service_available {
            SelectorManifestState::Loading
        } else {
            SelectorManifestState::Failed(FinancialIndexError::Unavailable)
        };
        Self {
            selected,
            manifest,
            active_category: None,
            filter_query: SmolStr::default(),
            limit,
            selection_error: None,
            category_scroll_y: 0.0,
            list_scroll_y: 0.0,
            category_list_handle: None,
            index_list_handle: None,
            mounted: None,
            shell_dirty: true,
            body_dirty: true,
            category_list_dirty: false,
            index_list_dirty: false,
        }
    }

    pub const fn is_ready(&self) -> bool {
        matches!(self.manifest, SelectorManifestState::Ready(_))
    }

    pub fn accept_catalog(&mut self, catalog: FinancialIndexCatalog, limit: Option<u32>) {
        if limit.is_some() {
            self.limit = limit;
        }
        let keep_category = self.active_category.as_ref().is_some_and(|code| {
            catalog
                .categories
                .iter()
                .any(|category| &category.code == code)
        });
        if !keep_category {
            self.active_category = catalog.categories.first().map(|c| c.code.clone());
        }
        self.filter_query = SmolStr::default();
        self.selection_error = None;
        self.category_scroll_y = 0.0;
        self.list_scroll_y = 0.0;
        self.manifest = SelectorManifestState::Ready(catalog);
        self.shell_dirty = true;
        self.body_dirty = true;
    }

    pub fn fail(&mut self, error: FinancialIndexError) {
        self.active_category = None;
        self.filter_query = SmolStr::default();
        self.selection_error = None;
        self.category_scroll_y = 0.0;
        self.list_scroll_y = 0.0;
        self.manifest = SelectorManifestState::Failed(error);
        self.shell_dirty = true;
        self.body_dirty = true;
    }

    pub fn begin_reload(&mut self) {
        self.active_category = None;
        self.filter_query = SmolStr::default();
        self.selection_error = None;
        self.category_scroll_y = 0.0;
        self.list_scroll_y = 0.0;
        self.manifest = SelectorManifestState::Loading;
        self.shell_dirty = true;
        self.body_dirty = true;
    }

    pub fn update_limit(&mut self, limit: Option<u32>) {
        if self.limit == limit {
            return;
        }
        self.limit = limit;
        if let Some(SelectorLimitError::Quota { .. }) = self.selection_error {
            let still_at_limit = self
                .limit
                .is_some_and(|lim| self.selected.len() >= lim as usize);
            if !still_at_limit {
                self.selection_error = None;
            }
        }
        self.body_dirty = true;
    }

    pub fn select_category(&mut self, category: SmolStr) {
        if self.active_category.as_ref() == Some(&category) {
            return;
        }
        self.active_category = Some(category);
        self.filter_query = SmolStr::default();
        self.list_scroll_y = 0.0;
        self.body_dirty = true;
    }

    pub fn set_filter(&mut self, query: SmolStr) {
        if self.filter_query == query {
            return;
        }
        self.filter_query = query;
        self.list_scroll_y = 0.0;
        self.body_dirty = true;
    }

    pub fn toggle_index(&mut self, topic: &FinancialIndexTopic) {
        if self.selected.contains(topic) {
            self.selected.remove(topic);
            self.selection_error = None;
        } else if self.selected.len() >= MAX_SELECTED_INDICES {
            self.selection_error = Some(SelectorLimitError::Capacity {
                limit: MAX_SELECTED_INDICES,
            });
        } else if let Some(limit) = self.limit
            && self.selected.len() >= limit as usize
        {
            self.selection_error = Some(SelectorLimitError::Quota { limit });
        } else {
            self.selected.insert(topic.clone());
            self.selection_error = None;
        }
        self.body_dirty = true;
    }

    pub fn scroll_categories(&mut self, delta_y: f32) {
        if delta_y.is_finite() && delta_y != 0.0 {
            let next = (self.category_scroll_y + delta_y).max(0.0);
            if (next - self.category_scroll_y).abs() > 0.25 {
                self.category_scroll_y = next;
                self.category_list_dirty = true;
            }
        }
    }

    pub fn set_category_scroll_y(&mut self, next_y: f32) {
        if next_y.is_finite() {
            let next = next_y.max(0.0);
            if (next - self.category_scroll_y).abs() > 0.25 {
                self.category_scroll_y = next;
                self.category_list_dirty = true;
            }
        }
    }

    pub fn scroll_list(&mut self, delta_y: f32) {
        if delta_y.is_finite() && delta_y != 0.0 {
            let next = (self.list_scroll_y + delta_y).max(0.0);
            if (next - self.list_scroll_y).abs() > 0.25 {
                self.list_scroll_y = next;
                self.index_list_dirty = true;
            }
        }
    }

    pub fn set_list_scroll_y(&mut self, next_y: f32) {
        if next_y.is_finite() {
            let next = next_y.max(0.0);
            if (next - self.list_scroll_y).abs() > 0.25 {
                self.list_scroll_y = next;
                self.index_list_dirty = true;
            }
        }
    }

    pub fn confirmed_selection(&self) -> Option<Vec<SelectedFinancialIndex>> {
        let SelectorManifestState::Ready(catalog) = &self.manifest else {
            return None;
        };
        let mut indices = Vec::with_capacity(self.selected.len().min(catalog.indices.len()));
        for descriptor in catalog.indices.iter() {
            if self.selected.contains(&descriptor.index.topic) {
                indices.push(descriptor.index.clone());
            }
        }
        Some(indices)
    }

    pub fn mark_theme_or_locale_dirty(&mut self) {
        self.shell_dirty = true;
        self.body_dirty = true;
    }

    pub fn close(&mut self, ctx: &mut UiContext<'_>) {
        self.category_list_handle = None;
        self.index_list_handle = None;
        let Some(mounted) = self.mounted.take() else {
            return;
        };
        mounted.ignore_dismiss.set(true);
        ctx.window.close_overlay_immediately(mounted.handle.id());
        ctx.window.mark_scene_dirty();
    }

    pub fn sync_ui(
        &mut self,
        ctx: &mut UiContext<'_>,
        actions: &UiActionQueue,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) {
        let is_ready = self.is_ready();
        let needs_shell = self.mounted.is_none()
            || self.shell_dirty
            || self
                .mounted
                .as_ref()
                .is_some_and(|m| m.shell_ready != is_ready);

        let mut restore_search_focus = self
            .mounted
            .as_ref()
            .and_then(|m| m.search_text_node)
            .is_some_and(|node| ctx.window.focused_node() == Some(node));

        if needs_shell {
            self.close(ctx);
            let (win_w, _win_h) = root_window_size(ctx);
            let dialog_w = (win_w - 40.0).clamp(760.0, 960.0);

            let confirm_actions = Rc::clone(actions);
            let confirm_wake = dispatcher.clone();
            let ignore_dismiss = Rc::new(Cell::new(false));
            let dismiss_flag = Rc::clone(&ignore_dismiss);
            let dismiss_actions = Rc::clone(actions);
            let dismiss_wake = dispatcher.clone();

            let handle = ModalShell::new(lang.text("widget.financial_index.choose"))
                .preset(ModalPreset::SplitPicker)
                .width(px(dialog_w))
                .show_footer(is_ready)
                .dismissible(true)
                .mount(
                    ctx,
                    Some(Box::new(move |_, _| {
                        if !dismiss_flag.get() {
                            dismiss_actions.borrow_mut().push(UiAction::CloseSelector);
                            dismiss_wake.wake();
                        }
                    })),
                );
            if let Some(footer) = handle.footer() {
                let pid = handle.id();
                let cancel_flag = Rc::new(Cell::new(false));
                let cf = Rc::clone(&cancel_flag);
                let cancel_btn = Button::new(lang.text("common.cancel"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Sm)
                    .mount_with(ctx, footer, move || cf.set(true));
                ctx.window
                    .on_event(cancel_btn.root(), EventPhase::Target, move |_, win| {
                        if cancel_flag.replace(false) {
                            win.dismiss_overlay(pid);
                        }
                        Propagation::Continue
                    });
                Button::new(lang.text("common.confirm"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Sm)
                    .mount_with(ctx, footer, move || {
                        confirm_actions.borrow_mut().push(UiAction::ConfirmSelector);
                        confirm_wake.wake();
                    });
            }
            clear_subtree_layout_cache(ctx, handle.scrim());

            self.mounted = Some(MountedDialog {
                handle,
                search_text_node: None,
                shell_ready: is_ready,
                ignore_dismiss,
            });
            self.shell_dirty = false;
            self.body_dirty = true;
        }

        if self.body_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            if !needs_shell {
                restore_search_focus = mounted
                    .search_text_node
                    .is_some_and(|node| ctx.window.focused_node() == Some(node));
            }
            let body_slot = mounted.handle.body();
            let search_node = self.render_body(
                ctx,
                body_slot,
                restore_search_focus,
                actions,
                dispatcher,
                lang,
            );
            if let Some(mounted) = self.mounted.as_mut() {
                mounted.search_text_node = search_node;
            }
            if restore_search_focus && let Some(node) = search_node {
                ctx.window.focus_node(node, false);
            }
            self.body_dirty = false;
            self.category_list_dirty = false;
            self.index_list_dirty = false;
        } else if (self.category_list_dirty || self.index_list_dirty)
            && let Some(mounted) = self.mounted.as_ref()
        {
            let (_win_w, win_h) = root_window_size(ctx);
            let panel_h = (win_h - 200.0).clamp(180.0, 380.0);
            let list_viewport_h = (panel_h - 48.0).max(INDEX_ROW_HEIGHT * 3.0);
            let mut need_full_rebuild = false;
            if let SelectorManifestState::Ready(catalog) = &self.manifest {
                let catalog = catalog.clone();
                let env = SelectorRenderEnv {
                    actions,
                    dispatcher,
                    lang,
                };
                if self.category_list_dirty {
                    if let Some(handle) = self
                        .category_list_handle
                        .as_ref()
                        .filter(|h| ctx.window.is_alive(h.root()))
                        .cloned()
                    {
                        let mut model = VirtualListModel::uniform(
                            catalog.categories.len(),
                            px(CATEGORY_ROW_HEIGHT),
                            px((panel_h - 8.0).max(CATEGORY_ROW_HEIGHT)),
                        );
                        model.scroll_by(self.category_scroll_y);
                        self.category_scroll_y = model.scroll_y.value();
                        handle.sync_theme(ctx.window, &ctx.theme);
                        self.sync_category_rows(ctx, &handle, &model, &catalog, &env);
                    } else {
                        need_full_rebuild = true;
                    }
                }
                if self.index_list_dirty && !need_full_rebuild {
                    let visible: Vec<FinancialIndexDescriptor> = catalog.descriptors_for(
                        self.active_category.as_ref(),
                        Some(self.filter_query.as_str()),
                    );
                    if !visible.is_empty()
                        && let Some(handle) = self
                            .index_list_handle
                            .as_ref()
                            .filter(|h| ctx.window.is_alive(h.root()))
                            .cloned()
                    {
                        let mut model = VirtualListModel::uniform(
                            visible.len(),
                            px(INDEX_ROW_HEIGHT),
                            px(list_viewport_h.max(INDEX_ROW_HEIGHT)),
                        );
                        model.scroll_by(self.list_scroll_y);
                        self.list_scroll_y = model.scroll_y.value();
                        handle.sync_theme(ctx.window, &ctx.theme);
                        self.sync_index_rows(ctx, &handle, &model, &visible, &env);
                    } else {
                        need_full_rebuild = true;
                    }
                }
            } else {
                need_full_rebuild = true;
            }
            if need_full_rebuild {
                let body_slot = mounted.handle.body();
                let search_node = self.render_body(
                    ctx,
                    body_slot,
                    restore_search_focus,
                    actions,
                    dispatcher,
                    lang,
                );
                if let Some(mounted) = self.mounted.as_mut() {
                    mounted.search_text_node = search_node;
                }
            } else {
                clear_subtree_layout_cache(ctx, mounted.handle.body());
            }
            self.category_list_dirty = false;
            self.index_list_dirty = false;
        }
    }

    fn render_body(
        &mut self,
        ctx: &mut UiContext<'_>,
        body_slot: NodeId,
        search_focused: bool,
        actions: &UiActionQueue,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) -> Option<NodeId> {
        self.category_list_handle = None;
        self.index_list_handle = None;
        clear_children_and_layout_cache(ctx, body_slot);

        let (win_w, win_h) = root_window_size(ctx);
        let dialog_w = (win_w - 40.0).clamp(360.0, 660.0);
        let panel_h = (win_h - 200.0).clamp(180.0, 380.0);
        let cat_col_w = if dialog_w < 460.0 { 124.0 } else { 168.0 };

        let container = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(panel_h))
                .gap(px(0.0), px(8.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let split = ctx.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_pane = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(cat_col_w))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::all(px(4.0)))
                    .overflow_hidden(),
            )
            .mount(ctx, split);
        ctx.set_a11y(
            left_pane,
            accesskit::Role::Tree,
            lang.text("widget.financial_index.choose"),
            None,
        );

        Separator::vertical().mount(ctx, split);

        let right_pane = ctx.mount_box(
            split,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(0.0), px(8.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mut search_text_node = None;

        match &self.manifest {
            SelectorManifestState::Loading => {
                let loading_box = ctx.mount_box(
                    right_pane,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center()
                        .gap(px(0.0), px(8.0)),
                    VisualStyle::default(),
                );
                BrandLoader::new(px(32.0)).mount(ctx, loading_box);
                ctx.mount_text(
                    loading_box,
                    lang.text("widget.financial_index.selector.loading"),
                    TextRole::Meta,
                    ctx.theme.palette.text_muted,
                    LayoutStyle::default(),
                );
            }
            SelectorManifestState::Failed(error) => {
                let failed_box = ctx.mount_box(
                    right_pane,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center()
                        .gap(px(0.0), px(10.0))
                        .padding(LogicalEdges::all(px(12.0))),
                    VisualStyle::default(),
                );
                EmptyState::new(lang.text("widget.financial_index.selector.load_failed"))
                    .description(error.localized_message(lang))
                    .icon(Some(IconName::AlertTriangle))
                    .mount(ctx, failed_box);
                let retry_actions = Rc::clone(actions);
                let retry_wake = dispatcher.clone();
                Button::new(lang.text("common.retry"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Sm)
                    .mount_with(ctx, failed_box, move || {
                        retry_actions
                            .borrow_mut()
                            .push(UiAction::RetrySelectorManifest);
                        retry_wake.wake();
                    });
            }
            SelectorManifestState::Ready(catalog) => {
                let catalog = catalog.clone();
                let list_viewport_h = (panel_h - 48.0).max(INDEX_ROW_HEIGHT * 3.0);
                let env = SelectorRenderEnv {
                    actions,
                    dispatcher,
                    lang,
                };
                self.render_category_pane(ctx, left_pane, &catalog, panel_h - 8.0, &env);
                search_text_node = self.render_right_ready_pane(
                    ctx,
                    right_pane,
                    &catalog,
                    list_viewport_h,
                    search_focused,
                    &env,
                );
            }
        }

        if let Some(error) = &self.selection_error {
            AlertBanner::new(error.localized_message(lang), AlertTone::Danger)
                .mount(ctx, container);
        }

        clear_subtree_layout_cache(ctx, body_slot);
        search_text_node
    }

    fn render_category_pane(
        &mut self,
        ctx: &mut UiContext<'_>,
        left_pane: NodeId,
        catalog: &FinancialIndexCatalog,
        viewport_h: f32,
        env: &SelectorRenderEnv<'_>,
    ) {
        let actions = env.actions;
        let dispatcher = env.dispatcher;
        let lang = env.lang;
        let mut model = VirtualListModel::uniform(
            catalog.categories.len(),
            px(CATEGORY_ROW_HEIGHT),
            px(viewport_h.max(CATEGORY_ROW_HEIGHT)),
        );
        model.scroll_by(self.category_scroll_y);
        self.category_scroll_y = model.scroll_y.value();

        let on_scroll: Option<ScrollCallback> = {
            let q = Rc::clone(actions);
            let wake = dispatcher.clone();
            Some(Rc::new(RefCell::new(move |delta_y: f32| {
                q.borrow_mut()
                    .push(UiAction::ScrollSelectorCategories(delta_y));
                wake.wake();
            })))
        };
        let on_scroll_to: Option<ScrollCallback> = {
            let q = Rc::clone(actions);
            let wake = dispatcher.clone();
            Some(Rc::new(RefCell::new(move |next_y: f32| {
                q.borrow_mut()
                    .push(UiAction::SetSelectorCategoriesScrollY(next_y));
                wake.wake();
            })))
        };

        let handle = VirtualList::new(lang.text("widget.financial_index.choose"))
            .separators(false)
            .mount(ctx, left_pane, on_scroll, on_scroll_to);
        self.sync_category_rows(ctx, &handle, &model, catalog, env);
        self.category_list_handle = Some(handle);
    }

    fn sync_category_rows(
        &self,
        ctx: &mut UiContext<'_>,
        handle: &VirtualListHandle,
        model: &VirtualListModel,
        catalog: &FinancialIndexCatalog,
        env: &SelectorRenderEnv<'_>,
    ) {
        let actions = env.actions;
        let dispatcher = env.dispatcher;
        let lang = env.lang;
        let active_category = self.active_category.clone();
        let selected = &self.selected;
        let palette = ctx.theme.palette;

        handle.sync_rows(ctx, model, |ctx, slot, idx| {
            let Some(category) = catalog.categories.get(idx) else {
                return;
            };
            let is_active = active_category.as_ref() == Some(&category.code);
            let label = SmolStr::new(category.name.get(lang.current()));
            let count_in_cat = catalog.selected_count_in_category(&category.code, selected);

            let visual = if is_active {
                VisualStyle::default()
                    .with_background(palette.accent_soft)
                    .with_radius(ctx.theme.radius.base)
                    .with_border(px(1.0), palette.accent_border)
            } else {
                ctx.theme.surface_visual(SurfaceRole::FlatRow)
            };

            let row = ctx.mount_box(
                slot,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(CATEGORY_ROW_HEIGHT))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(px(4.0), px(0.0))
                    .overflow_hidden(),
                visual,
            );
            ctx.set_a11y(
                row,
                accesskit::Role::TreeItem,
                label.clone(),
                Some(if is_active {
                    SmolStr::new_static("selected")
                } else {
                    SmolStr::new_static("unselected")
                }),
            );
            ctx.set_focusable(row, FocusPolicy::TabStop);
            ctx.set_cursor(row, Cursor::Pointer);

            let cat_code = category.code.clone();
            let q = Rc::clone(actions);
            let wake = dispatcher.clone();
            wire_click_handler(ctx, row, false, move || {
                q.borrow_mut()
                    .push(UiAction::SelectCategory(cat_code.clone()));
                wake.wake();
            });

            let mut text_style = ctx.theme.text_style(
                TextRole::ControlLabel,
                if is_active {
                    palette.accent
                } else {
                    palette.text_primary
                },
            );
            text_style.wrap = TextWrap::NoWrap;
            text_style.overflow = TextOverflow::Ellipsis;
            text_style.max_lines = Some(1);
            ctx.mount_text_styled(
                row,
                label,
                text_style,
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .flex_shrink(1.0),
            );

            if count_in_cat > 0 {
                Badge::new(format_smolstr!("{count_in_cat}"))
                    .tone(if is_active {
                        BadgeTone::Accent
                    } else {
                        BadgeTone::Neutral
                    })
                    .mount(ctx, row);
            }
        });
    }

    fn render_right_ready_pane(
        &mut self,
        ctx: &mut UiContext<'_>,
        right_pane: NodeId,
        catalog: &FinancialIndexCatalog,
        list_viewport_h: f32,
        search_focused: bool,
        env: &SelectorRenderEnv<'_>,
    ) -> Option<NodeId> {
        let actions = env.actions;
        let dispatcher = env.dispatcher;
        let lang = env.lang;
        let top_bar = ctx.mount_box(
            right_pane,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let search_wrap = ctx.mount_box(
            top_bar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let placeholder = lang.text("widget.financial_index.selector.filter_placeholder");
        let filter_actions = Rc::clone(actions);
        let filter_wake = dispatcher.clone();
        let search_handle = SearchInput::new(self.filter_query.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .a11y_label(placeholder)
            .focused(search_focused)
            .mount_with(
                ctx,
                search_wrap,
                move |next| {
                    filter_actions
                        .borrow_mut()
                        .push(UiAction::FilterSelector(next));
                    filter_wake.wake();
                },
                |_submitted| {},
            );
        let search_text_node = search_handle.text_node();

        if let Some(limit) = self.limit {
            let current = self.selected.len() as u32;
            let quota_text = t!(
                lang.translate(),
                "widget.financial_index.selector.selection_count",
                current = current,
                limit = limit
            );
            let tone = if current >= limit {
                BadgeTone::Warning
            } else {
                BadgeTone::Neutral
            };
            let badge = Badge::new(quota_text.clone())
                .tone(tone)
                .mount(ctx, top_bar)
                .root();
            ctx.set_a11y(
                badge,
                accesskit::Role::Status,
                SmolStr::new_static("Quota"),
                Some(quota_text),
            );
        }

        let list_panel = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .width_percent(1.0)
                    .min_size(px(0.0), px(0.0))
                    .padding(LogicalEdges::all(px(4.0)))
                    .overflow_hidden(),
            )
            .mount(ctx, right_pane);

        let visible: Vec<FinancialIndexDescriptor> = catalog.descriptors_for(
            self.active_category.as_ref(),
            Some(self.filter_query.as_str()),
        );

        if visible.is_empty() {
            let empty_key = if self.filter_query.trim().is_empty() {
                "widget.financial_index.selector.empty"
            } else {
                "common.no_matches"
            };
            EmptyState::new(lang.text(empty_key)).mount(ctx, list_panel);
            return Some(search_text_node);
        }

        let mut model = VirtualListModel::uniform(
            visible.len(),
            px(INDEX_ROW_HEIGHT),
            px(list_viewport_h.max(INDEX_ROW_HEIGHT)),
        );
        model.scroll_by(self.list_scroll_y);
        self.list_scroll_y = model.scroll_y.value();

        let on_scroll: Option<ScrollCallback> = {
            let q = Rc::clone(actions);
            let wake = dispatcher.clone();
            Some(Rc::new(RefCell::new(move |delta_y: f32| {
                q.borrow_mut().push(UiAction::ScrollSelectorList(delta_y));
                wake.wake();
            })))
        };
        let on_scroll_to: Option<ScrollCallback> = {
            let q = Rc::clone(actions);
            let wake = dispatcher.clone();
            Some(Rc::new(RefCell::new(move |next_y: f32| {
                q.borrow_mut()
                    .push(UiAction::SetSelectorListScrollY(next_y));
                wake.wake();
            })))
        };

        let handle = VirtualList::new(lang.text("widget.financial_index.index"))
            .separators(false)
            .mount(ctx, list_panel, on_scroll, on_scroll_to);
        self.sync_index_rows(ctx, &handle, &model, &visible, env);
        self.index_list_handle = Some(handle);

        Some(search_text_node)
    }

    fn sync_index_rows(
        &self,
        ctx: &mut UiContext<'_>,
        handle: &VirtualListHandle,
        model: &VirtualListModel,
        visible: &[FinancialIndexDescriptor],
        env: &SelectorRenderEnv<'_>,
    ) {
        let actions = env.actions;
        let dispatcher = env.dispatcher;
        let lang = env.lang;
        let at_limit = self.selected.len() >= MAX_SELECTED_INDICES
            || self
                .limit
                .is_some_and(|lim| self.selected.len() >= lim as usize);
        let selected = &self.selected;
        let palette = ctx.theme.palette;

        handle.sync_rows(ctx, model, |ctx, slot, idx| {
            let Some(descriptor) = visible.get(idx) else {
                return;
            };
            let topic = &descriptor.index.topic;
            let is_selected = selected.contains(topic);
            let display_name = SmolStr::new(descriptor.index.name.get(lang.current()));
            let code = SmolStr::new(topic.code());

            let row_visual = if is_selected {
                VisualStyle::default()
                    .with_background(palette.accent_soft)
                    .with_radius(ctx.theme.radius.base)
                    .with_border(px(1.0), palette.accent_border)
            } else {
                ctx.theme.surface_visual(SurfaceRole::FlatRow)
            };

            let row = ctx.mount_box(
                slot,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(INDEX_ROW_HEIGHT))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(px(8.0), px(0.0))
                    .overflow_hidden(),
                row_visual,
            );
            ctx.set_a11y(
                row,
                accesskit::Role::CheckBox,
                format_smolstr!("{display_name} ({code})"),
                Some(if is_selected {
                    SmolStr::new_static("checked")
                } else {
                    SmolStr::new_static("unchecked")
                }),
            );
            ctx.set_focusable(row, FocusPolicy::TabStop);
            ctx.set_cursor(row, Cursor::Pointer);

            let toggle_topic = topic.clone();
            let q = Rc::clone(actions);
            let wake = dispatcher.clone();
            wire_click_handler(ctx, row, false, move || {
                q.borrow_mut()
                    .push(UiAction::ToggleIndex(toggle_topic.clone()));
                wake.wake();
            });

            let left = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .align_center()
                    .gap(px(8.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );

            let check_box_vis = if is_selected {
                VisualStyle::default()
                    .with_background(palette.accent)
                    .with_radius(ctx.theme.radius.base)
                    .with_border(px(1.0), palette.accent_border)
            } else {
                VisualStyle::default()
                    .with_background(palette.input_well)
                    .with_radius(ctx.theme.radius.base)
                    .with_border(px(1.0), palette.border_default)
            };
            let check_sz = ctx.theme.control_geom.check_size;
            let check_box = ctx.mount_box(
                left,
                LayoutStyle::default()
                    .row()
                    .size(check_sz, check_sz)
                    .align_center()
                    .justify_center()
                    .flex_shrink(0.0),
                check_box_vis,
            );
            if is_selected {
                Icon::new(IconName::Check)
                    .icon_size(IconSize::Xs)
                    .color(palette.on_accent)
                    .mount(ctx, check_box);
            }

            let name_color = if is_selected {
                palette.text_primary
            } else if at_limit {
                palette.text_muted
            } else {
                palette.text_primary
            };
            let mut name_style = ctx.theme.text_style(TextRole::ControlLabel, name_color);
            name_style.wrap = TextWrap::NoWrap;
            name_style.overflow = TextOverflow::Ellipsis;
            name_style.max_lines = Some(1);
            ctx.mount_text_styled(
                left,
                display_name,
                name_style,
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .flex_shrink(1.0),
            );

            let mut code_style = ctx
                .theme
                .text_style(TextRole::NumericCompact, palette.text_muted);
            code_style.font_weight = 500;
            code_style.wrap = TextWrap::NoWrap;
            ctx.mount_text_styled(
                row,
                code,
                code_style,
                LayoutStyle::default().flex_shrink(0.0),
            );
        });
    }
}

fn root_window_size(ctx: &UiContext<'_>) -> (f32, f32) {
    ctx.window
        .node_geometry(ctx.root())
        .map(|g| {
            (
                g.world_rect.size.width.value(),
                g.world_rect.size.height.value(),
            )
        })
        .filter(|&(w, h)| w > 100.0 && h > 100.0)
        .unwrap_or((1280.0, 800.0))
}
