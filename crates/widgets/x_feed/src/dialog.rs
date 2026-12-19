use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use ahash::AHashMap;
use i18n::t;
use kytrix_model::domains::{XSelection, XSelectionStatus, XUserProfile};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader},
        input::SearchInput,
        overlay::{ModalHandle, ModalPreset, ModalShell},
        tabs::{TabBar, TabItem},
        virtual_list::{ScrollCallback, VirtualList, VirtualListHandle, VirtualListModel},
    },
    interaction::{EventPhase, Propagation},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::{ContentBox, EmptyState},
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    model::{
        DialogError, DialogNotice, DialogPage, MediaEntry, SelectionData,
        format_followers_following, selection_matches_filter, selection_status_label,
        selection_username, strip_paragraph_markup,
    },
    ui::{
        UiAction, UiActionQueue, clear_children_and_layout_cache, clear_subtree_layout_cache,
        render_avatar,
    },
};

const DIALOG_ROW_HEIGHT_PX: f32 = 58.0;
const DIALOG_AVATAR_SIZE_PX: f32 = 34.0;

pub struct DialogRenderContext<'a> {
    pub signed_in: bool,
    pub stream_ready: bool,
    pub selections: Option<&'a SelectionData>,
    pub effective_limit: Option<usize>,
    pub hints: &'a AHashMap<u64, SmolStr>,
    pub media: &'a AHashMap<SmolStr, MediaEntry>,
    pub fetching: bool,
    pub searching: bool,
    pub mutating: bool,
    pub load_error: Option<&'a DialogError>,
    pub search_results: Option<&'a Arc<[XUserProfile]>>,
    pub search_error: Option<&'a DialogError>,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

struct MountedDialog {
    handle: ModalHandle,
    active_input_node: Option<NodeId>,
    ignore_dismiss: Rc<Cell<bool>>,
    dismissed: Rc<Cell<bool>>,
}

pub struct ManageAccountsDialog {
    page: DialogPage,
    filter_text: SmolStr,
    search_query: SmolStr,
    notice: Option<DialogNotice>,
    monitored_scroll_y: f32,
    results_scroll_y: f32,
    monitored_list_handle: Option<VirtualListHandle>,
    results_list_handle: Option<VirtualListHandle>,
    mounted: Option<MountedDialog>,
    shell_dirty: bool,
    body_dirty: bool,
    list_dirty: bool,
}

impl Default for ManageAccountsDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl ManageAccountsDialog {
    pub fn new() -> Self {
        Self {
            page: DialogPage::Monitored,
            filter_text: SmolStr::default(),
            search_query: SmolStr::default(),
            notice: None,
            monitored_scroll_y: 0.0,
            results_scroll_y: 0.0,
            monitored_list_handle: None,
            results_list_handle: None,
            mounted: None,
            shell_dirty: true,
            body_dirty: true,
            list_dirty: false,
        }
    }

    pub const fn page(&self) -> DialogPage {
        self.page
    }

    pub fn set_page(&mut self, page: DialogPage) {
        if self.page != page {
            self.page = page;
            self.notice = None;
            self.body_dirty = true;
        }
    }

    pub fn search_query(&self) -> &SmolStr {
        &self.search_query
    }

    pub fn set_filter_text(&mut self, value: SmolStr) {
        if self.filter_text != value {
            self.filter_text = value;
            self.monitored_scroll_y = 0.0;
            self.body_dirty = true;
        }
    }

    pub fn set_search_query(&mut self, value: SmolStr) {
        if self.search_query != value {
            self.search_query = value;
            self.results_scroll_y = 0.0;
            if matches!(self.notice, Some(DialogNotice::Error(_))) {
                self.notice = None;
            }
            self.body_dirty = true;
        }
    }

    pub fn set_notice(&mut self, notice: Option<DialogNotice>) {
        if self.notice != notice {
            self.notice = notice;
            self.body_dirty = true;
        }
    }

    pub fn scroll_monitored(&mut self, delta_y: f32) {
        if delta_y.is_finite() {
            self.monitored_scroll_y = (self.monitored_scroll_y + delta_y).max(0.0);
            self.list_dirty = true;
        }
    }

    pub fn set_monitored_scroll_y(&mut self, next_y: f32) {
        if next_y.is_finite() {
            self.monitored_scroll_y = next_y.max(0.0);
            self.list_dirty = true;
        }
    }

    pub fn scroll_results(&mut self, delta_y: f32) {
        if delta_y.is_finite() {
            self.results_scroll_y = (self.results_scroll_y + delta_y).max(0.0);
            self.list_dirty = true;
        }
    }

    pub fn set_results_scroll_y(&mut self, next_y: f32) {
        if next_y.is_finite() {
            self.results_scroll_y = next_y.max(0.0);
            self.list_dirty = true;
        }
    }

    pub fn mark_body_dirty(&mut self) {
        self.body_dirty = true;
    }

    pub fn mark_shell_dirty(&mut self) {
        self.shell_dirty = true;
        self.body_dirty = true;
    }

    pub fn is_externally_dismissed(&self, ctx: &UiContext<'_>) -> bool {
        let Some(mounted) = self.mounted.as_ref() else {
            return false;
        };
        mounted.dismissed.get()
            || !ctx.window.has_open_popups()
            || !ctx.window.is_alive(mounted.handle.scrim())
    }

    pub fn close(&mut self, ctx: &mut UiContext<'_>) {
        self.monitored_list_handle = None;
        self.results_list_handle = None;
        let Some(mounted) = self.mounted.take() else {
            return;
        };
        mounted.ignore_dismiss.set(true);
        let scrim = mounted.handle.scrim();
        if ctx.window.is_alive(scrim) {
            clear_subtree_layout_cache(ctx, scrim);
        }
        ctx.window.close_overlay_immediately(mounted.handle.id());
        ctx.window.mark_scene_dirty();
    }

    pub fn sync_ui(&mut self, ctx: &mut UiContext<'_>, state: &DialogRenderContext<'_>) {
        let needs_shell = self.mounted.is_none() || self.shell_dirty;
        let mut restore_input_focus = self
            .mounted
            .as_ref()
            .and_then(|mounted| mounted.active_input_node)
            .is_some_and(|node| ctx.window.focused_node() == Some(node));

        if needs_shell {
            self.close(ctx);
            let (win_w, _win_h) = root_window_size(ctx);
            let dialog_w = (win_w - 40.0).clamp(360.0, 620.0);

            let ignore_dismiss = Rc::new(Cell::new(false));
            let dismiss_flag = Rc::clone(&ignore_dismiss);
            let dismissed = Rc::new(Cell::new(false));
            let dismissed_flag = Rc::clone(&dismissed);
            let dismiss_actions = Rc::clone(state.actions);
            let dismiss_wake = state.dispatcher.clone();

            let handle = ModalShell::new(state.lang.text("widget.x_feed.dialog_title"))
                .preset(ModalPreset::Form)
                .width(px(dialog_w))
                .show_footer(true)
                .dismissible(true)
                .mount(
                    ctx,
                    Some(Box::new(move |_, _| {
                        dismissed_flag.set(true);
                        if !dismiss_flag.get() {
                            dismiss_actions
                                .borrow_mut()
                                .push(UiAction::CloseManageDialog);
                            dismiss_wake.wake();
                        }
                    })),
                );
            if let Some(footer) = handle.footer() {
                let pid = handle.id();
                let close_flag = Rc::new(Cell::new(false));
                let cf = Rc::clone(&close_flag);
                let close_btn = Button::new(state.lang.text("common.close"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Sm)
                    .mount_with(ctx, footer, move || cf.set(true));
                ctx.window
                    .on_event(close_btn.root(), EventPhase::Target, move |_, win| {
                        if close_flag.replace(false) {
                            win.dismiss_overlay(pid);
                        }
                        Propagation::Continue
                    });
            }
            clear_subtree_layout_cache(ctx, handle.scrim());

            self.mounted = Some(MountedDialog {
                handle,
                active_input_node: None,
                ignore_dismiss,
                dismissed,
            });
            self.shell_dirty = false;
            self.body_dirty = true;
        }

        if self.body_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            if !needs_shell {
                restore_input_focus = mounted
                    .active_input_node
                    .is_some_and(|node| ctx.window.focused_node() == Some(node));
            }
            let body_slot = mounted.handle.body();
            let input_node = self.render_body(ctx, body_slot, restore_input_focus, state);
            if let Some(mounted) = self.mounted.as_mut() {
                mounted.active_input_node = input_node;
            }
            if restore_input_focus && let Some(node) = input_node {
                ctx.window.focus_node(node, false);
            }
            self.body_dirty = false;
            self.list_dirty = false;
        } else if self.list_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            let (_win_w, win_h) = root_window_size(ctx);
            let panel_h = (win_h - 210.0).clamp(220.0, 420.0);
            let list_h = (panel_h - 140.0).max(DIALOG_ROW_HEIGHT_PX * 2.0);
            let synced = match self.page {
                DialogPage::Monitored => {
                    if let Some(data) = state.selections
                        && let Some(handle) = self
                            .monitored_list_handle
                            .as_ref()
                            .filter(|h| ctx.window.is_alive(h.root()))
                            .cloned()
                    {
                        let filtered: Vec<&XSelection> = data
                            .selections()
                            .iter()
                            .filter(|selection| {
                                selection_matches_filter(
                                    selection,
                                    state.hints,
                                    self.filter_text.as_str(),
                                )
                            })
                            .collect();
                        if filtered.is_empty() {
                            false
                        } else {
                            let mut model = VirtualListModel::uniform(
                                filtered.len(),
                                px(DIALOG_ROW_HEIGHT_PX),
                                px(list_h.max(DIALOG_ROW_HEIGHT_PX)),
                            );
                            model.scroll_by(self.monitored_scroll_y);
                            self.monitored_scroll_y = model.scroll_y.value();
                            handle.sync_theme(ctx.window, &ctx.theme);
                            self.sync_monitored_rows(ctx, &handle, &model, &filtered, state);
                            clear_subtree_layout_cache(ctx, mounted.handle.body());
                            true
                        }
                    } else {
                        false
                    }
                }
                DialogPage::Add => {
                    if let Some(profiles) = state.search_results
                        && !profiles.is_empty()
                        && let Some(handle) = self
                            .results_list_handle
                            .as_ref()
                            .filter(|h| ctx.window.is_alive(h.root()))
                            .cloned()
                    {
                        let mut model = VirtualListModel::uniform(
                            profiles.len(),
                            px(DIALOG_ROW_HEIGHT_PX),
                            px(list_h.max(DIALOG_ROW_HEIGHT_PX)),
                        );
                        model.scroll_by(self.results_scroll_y);
                        self.results_scroll_y = model.scroll_y.value();
                        handle.sync_theme(ctx.window, &ctx.theme);
                        self.sync_search_result_rows(ctx, &handle, &model, profiles, state);
                        clear_subtree_layout_cache(ctx, mounted.handle.body());
                        true
                    } else {
                        false
                    }
                }
            };
            if !synced {
                let body_slot = mounted.handle.body();
                let input_node = self.render_body(ctx, body_slot, restore_input_focus, state);
                if let Some(mounted) = self.mounted.as_mut() {
                    mounted.active_input_node = input_node;
                }
            }
            self.list_dirty = false;
        }
    }

    fn render_body(
        &mut self,
        ctx: &mut UiContext<'_>,
        body_slot: NodeId,
        input_focused: bool,
        state: &DialogRenderContext<'_>,
    ) -> Option<NodeId> {
        self.monitored_list_handle = None;
        self.results_list_handle = None;
        clear_children_and_layout_cache(ctx, body_slot);

        let (_win_w, win_h) = root_window_size(ctx);
        let panel_h = (win_h - 210.0).clamp(220.0, 420.0);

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

        let top_bar = ctx.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let tab_items = vec![
            TabItem::new("monitored", state.lang.text("widget.x_feed.dialog_title")),
            TabItem::new("add", state.lang.text("widget.x_feed.add_account")),
        ];
        let active_tab = match self.page {
            DialogPage::Monitored => 0,
            DialogPage::Add => 1,
        };
        let tab_queue = Rc::clone(state.actions);
        let tab_wake = state.dispatcher.clone();
        TabBar::new(tab_items, active_tab).mount_with(ctx, top_bar, move |idx| {
            let page = if idx == 0 {
                DialogPage::Monitored
            } else {
                DialogPage::Add
            };
            tab_queue
                .borrow_mut()
                .push(UiAction::SelectDialogPage(page));
            tab_wake.wake();
        });

        let right_controls = ctx.mount_box(
            top_bar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let count = state.selections.map_or(0, SelectionData::len);
        if let Some(limit) = state.effective_limit {
            let quota_text = t!(
                state.lang.translate(),
                "widget.x_feed.monitored_accounts",
                current = count,
                limit = limit
            );
            let badge_value = format_smolstr!("{count}/{limit}");
            let tone = if count >= limit {
                BadgeTone::Warning
            } else {
                BadgeTone::Neutral
            };
            let badge = Badge::new(badge_value.clone())
                .tone(tone)
                .mount(ctx, right_controls)
                .root();
            ctx.set_a11y(
                badge,
                accesskit::Role::Status,
                quota_text,
                Some(badge_value),
            );
        }

        let can_refresh = state.signed_in && !state.fetching && !state.mutating;
        let refresh_queue = Rc::clone(state.actions);
        let refresh_wake = state.dispatcher.clone();
        IconButton::new(IconName::Refresh, state.lang.text("widget.x_feed.refresh"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .disabled(!can_refresh)
            .mount_with(ctx, right_controls, move || {
                refresh_queue.borrow_mut().push(UiAction::RefreshSelections);
                refresh_wake.wake();
            });

        if let Some(limit) = state.effective_limit {
            let quota_line = t!(
                state.lang.translate(),
                "widget.x_feed.monitored_accounts",
                current = count,
                limit = limit
            );
            let mut q_style = ctx
                .theme
                .text_style(TextRole::Meta, ctx.theme.palette.text_secondary)
                .tabular();
            q_style.wrap = TextWrap::NoWrap;
            q_style.overflow = TextOverflow::Ellipsis;
            q_style.max_lines = Some(1);
            ctx.mount_text_styled(
                container,
                quota_line,
                q_style,
                LayoutStyle::default().width_percent(1.0).flex_shrink(0.0),
            );
        }

        if let Some(notice) = &self.notice {
            match notice {
                DialogNotice::Added => {
                    let msg = strip_paragraph_markup(&state.lang.text("widget.x_feed.add_success"));
                    AlertBanner::new(msg, AlertTone::Success).mount(ctx, container);
                }
                DialogNotice::Error(error) => {
                    let mut banner =
                        AlertBanner::new(error.localized_message(state.lang), AlertTone::Danger);
                    if let Some(detail) = error.detail() {
                        banner = banner.detail(detail);
                    }
                    banner.mount(ctx, container);
                }
            }
        }

        let input_node = match self.page {
            DialogPage::Monitored => {
                self.render_monitored_page(ctx, container, panel_h, input_focused, state)
            }
            DialogPage::Add => self.render_add_page(ctx, container, panel_h, input_focused, state),
        };

        clear_subtree_layout_cache(ctx, body_slot);
        input_node
    }

    fn render_monitored_page(
        &mut self,
        ctx: &mut UiContext<'_>,
        container: NodeId,
        panel_h: f32,
        input_focused: bool,
        state: &DialogRenderContext<'_>,
    ) -> Option<NodeId> {
        let placeholder = state.lang.text("widget.x_feed.filter_placeholder");
        let change_queue = Rc::clone(state.actions);
        let change_wake = state.dispatcher.clone();
        let filter_input_handle = SearchInput::new(self.filter_text.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .a11y_label(placeholder)
            .disabled(!state.signed_in || state.selections.is_none())
            .focused(input_focused)
            .mount_with(
                ctx,
                container,
                move |next| {
                    change_queue
                        .borrow_mut()
                        .push(UiAction::SetFilterText(next));
                    change_wake.wake();
                },
                |_| {},
            );
        let filter_input_node = filter_input_handle.text_node();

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
            .mount(ctx, container);

        if !state.signed_in {
            let text = strip_paragraph_markup(&state.lang.text("widget.x_feed.logged_out"));
            EmptyState::new(text)
                .icon(Some(IconName::Lock))
                .mount(ctx, list_panel);
        } else if state.selections.is_none() && state.fetching {
            render_centered_loading(
                ctx,
                list_panel,
                state.lang.text("widget.x_feed.loading_accounts"),
            );
        } else if let (None, Some(error)) = (state.selections, state.load_error) {
            render_retry_empty_state(
                ctx,
                list_panel,
                state.lang.text("widget.x_feed.load_failed"),
                error.localized_message(state.lang),
                UiAction::RefreshSelections,
                state,
            );
        } else if let Some(data) = state.selections {
            if data.is_empty() {
                EmptyState::new(state.lang.text("widget.x_feed.empty_accounts"))
                    .icon(Some(IconName::Globe))
                    .mount(ctx, list_panel);
            } else {
                let filtered: Vec<&XSelection> = data
                    .selections()
                    .iter()
                    .filter(|selection| {
                        selection_matches_filter(selection, state.hints, self.filter_text.as_str())
                    })
                    .collect();
                if filtered.is_empty() {
                    EmptyState::new(state.lang.text("common.no_matches"))
                        .icon(Some(IconName::Search))
                        .mount(ctx, list_panel);
                } else {
                    let list_h = (panel_h - 140.0).max(DIALOG_ROW_HEIGHT_PX * 2.0);
                    self.render_monitored_list(ctx, list_panel, &filtered, list_h, state);
                }
            }
        } else if !state.stream_ready {
            render_centered_loading(ctx, list_panel, state.lang.text("common.connecting"));
        }

        Some(filter_input_node)
    }

    fn render_monitored_list(
        &mut self,
        ctx: &mut UiContext<'_>,
        list_panel: NodeId,
        rows: &[&XSelection],
        viewport_h: f32,
        state: &DialogRenderContext<'_>,
    ) {
        let mut model = VirtualListModel::uniform(
            rows.len(),
            px(DIALOG_ROW_HEIGHT_PX),
            px(viewport_h.max(DIALOG_ROW_HEIGHT_PX)),
        );
        model.scroll_by(self.monitored_scroll_y);
        self.monitored_scroll_y = model.scroll_y.value();

        let on_scroll: Option<ScrollCallback> = {
            let queue = Rc::clone(state.actions);
            let wake = state.dispatcher.clone();
            Some(Rc::new(RefCell::new(move |delta_y: f32| {
                queue
                    .borrow_mut()
                    .push(UiAction::ScrollDialogMonitored(delta_y));
                wake.wake();
            })))
        };
        let on_scroll_to: Option<ScrollCallback> = {
            let queue = Rc::clone(state.actions);
            let wake = state.dispatcher.clone();
            Some(Rc::new(RefCell::new(move |next_y: f32| {
                queue
                    .borrow_mut()
                    .push(UiAction::SetDialogMonitoredScrollY(next_y));
                wake.wake();
            })))
        };

        let handle = VirtualList::new(state.lang.text("widget.x_feed.dialog_title"))
            .separators(true)
            .mount(ctx, list_panel, on_scroll, on_scroll_to);
        self.sync_monitored_rows(ctx, &handle, &model, rows, state);
        self.monitored_list_handle = Some(handle);
    }

    fn sync_monitored_rows(
        &self,
        ctx: &mut UiContext<'_>,
        handle: &VirtualListHandle,
        model: &VirtualListModel,
        rows: &[&XSelection],
        state: &DialogRenderContext<'_>,
    ) {
        let delete_disabled = !state.signed_in || state.fetching || state.mutating;

        handle.sync_rows(ctx, model, |ctx, slot, idx| {
            let Some(selection) = rows.get(idx).copied() else {
                return;
            };
            let (title, subtitle, avatar_url, verified) = match selection.profile.as_ref() {
                Some(profile) => (
                    profile.display_name.clone(),
                    format_smolstr!("@{}", profile.username),
                    profile.avatar_url.clone(),
                    profile.verified,
                ),
                None => {
                    let fallback_title = selection_username(selection, state.hints)
                        .map(|name| format_smolstr!("@{name}"))
                        .unwrap_or_else(|| {
                            t!(
                                state.lang.translate(),
                                "widget.x_feed.account_id",
                                id = selection.x_user_id
                            )
                        });
                    (
                        fallback_title,
                        t!(
                            state.lang.translate(),
                            "widget.x_feed.account_id",
                            id = selection.x_user_id
                        ),
                        SmolStr::new_static(""),
                        false,
                    )
                }
            };
            ctx.set_a11y(slot, accesskit::Role::ListItem, title.clone(), None);

            let row = ctx.mount_box(
                slot,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(DIALOG_ROW_HEIGHT_PX))
                    .padding(LogicalEdges::xy(px(8.0), px(4.0)))
                    .align_center()
                    .gap(px(8.0), px(0.0))
                    .min_width(px(0.0))
                    .overflow_hidden(),
                ctx.theme.surface_visual(SurfaceRole::FlatRow),
            );

            render_avatar(
                ctx,
                row,
                &avatar_url,
                title.as_str(),
                DIALOG_AVATAR_SIZE_PX,
                state.media,
            );

            let text_col = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .flex_shrink(1.0)
                    .gap(px(0.0), px(2.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );

            let title_row = ctx.mount_box(
                text_col,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(5.0), px(0.0))
                    .min_width(px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let mut name_style = ctx
                .theme
                .text_style(TextRole::ControlLabel, ctx.theme.palette.text_primary)
                .with_weight(600);
            name_style.wrap = TextWrap::NoWrap;
            name_style.overflow = TextOverflow::Ellipsis;
            name_style.max_lines = Some(1);
            ctx.mount_text_styled(
                title_row,
                title.clone(),
                name_style,
                LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
            );
            if verified {
                Icon::new(IconName::CheckCircle)
                    .icon_size(IconSize::Xs)
                    .color(ctx.theme.palette.accent)
                    .mount(ctx, title_row);
            }

            let mut sub_style = ctx
                .theme
                .text_style(TextRole::Meta, ctx.theme.palette.text_muted);
            sub_style.wrap = TextWrap::NoWrap;
            sub_style.overflow = TextOverflow::Ellipsis;
            sub_style.max_lines = Some(1);
            ctx.mount_text_styled(
                text_col,
                subtitle,
                sub_style,
                LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
            );

            let status_tone = match selection.status {
                XSelectionStatus::Active => BadgeTone::Success,
                XSelectionStatus::Pending => BadgeTone::Warning,
                XSelectionStatus::Paused => BadgeTone::Neutral,
            };
            Badge::new(selection_status_label(selection.status, state.lang))
                .tone(status_tone)
                .mount(ctx, row);

            let account_label = selection_username(selection, state.hints)
                .map(|name| format_smolstr!("@{name}"))
                .unwrap_or_else(|| format_smolstr!("{}", selection.x_user_id));
            let delete_a11y = t!(
                state.lang.translate(),
                "widget.x_feed.delete_account",
                account = account_label
            );
            let user_id = selection.x_user_id;
            let queue = Rc::clone(state.actions);
            let wake = state.dispatcher.clone();
            IconButton::new(IconName::Trash, delete_a11y)
                .tone(ButtonTone::Danger)
                .size(ControlSize::Xs)
                .disabled(delete_disabled)
                .mount_with(ctx, row, move || {
                    queue.borrow_mut().push(UiAction::DeleteAccount(user_id));
                    wake.wake();
                });
        });
    }

    fn render_add_page(
        &mut self,
        ctx: &mut UiContext<'_>,
        container: NodeId,
        panel_h: f32,
        input_focused: bool,
        state: &DialogRenderContext<'_>,
    ) -> Option<NodeId> {
        let search_row = ctx.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .gap(px(8.0), px(0.0))
                .min_width(px(0.0)),
            VisualStyle::default(),
        );

        let input_wrap = ctx.mount_box(
            search_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let search_enabled = state.signed_in && !state.searching && !state.mutating;
        let placeholder = state.lang.text("widget.x_feed.search_placeholder");
        let is_invalid = matches!(
            self.notice,
            Some(DialogNotice::Error(DialogError::InvalidSearchQuery))
        );
        let change_queue = Rc::clone(state.actions);
        let change_wake = state.dispatcher.clone();
        let submit_queue = Rc::clone(state.actions);
        let submit_wake = state.dispatcher.clone();
        let query_input_handle = SearchInput::new(self.search_query.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .a11y_label(placeholder)
            .disabled(!state.signed_in)
            .invalid(is_invalid)
            .focused(input_focused)
            .mount_with(
                ctx,
                input_wrap,
                move |next| {
                    change_queue
                        .borrow_mut()
                        .push(UiAction::SetSearchQuery(next));
                    change_wake.wake();
                },
                move |_| {
                    submit_queue.borrow_mut().push(UiAction::SubmitSearch);
                    submit_wake.wake();
                },
            );
        let query_input_node = query_input_handle.text_node();

        let btn_wrap = ctx.mount_box(
            search_row,
            LayoutStyle::default().row().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let search_queue = Rc::clone(state.actions);
        let search_wake = state.dispatcher.clone();
        Button::new(state.lang.text("widget.x_feed.search_users"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Search)
            .disabled(!search_enabled)
            .mount_with(ctx, btn_wrap, move || {
                search_queue.borrow_mut().push(UiAction::SubmitSearch);
                search_wake.wake();
            });

        let results_panel = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .width_percent(1.0)
                    .min_size(px(0.0), px(0.0))
                    .padding(LogicalEdges::all(px(4.0)))
                    .overflow_hidden(),
            )
            .mount(ctx, container);

        if !state.signed_in {
            let text = strip_paragraph_markup(&state.lang.text("widget.x_feed.logged_out"));
            EmptyState::new(text)
                .icon(Some(IconName::Lock))
                .mount(ctx, results_panel);
        } else if state.searching {
            render_centered_loading(
                ctx,
                results_panel,
                state.lang.text("widget.x_feed.searching_users"),
            );
        } else if let Some(error) = state.search_error {
            render_retry_empty_state(
                ctx,
                results_panel,
                state.lang.text("widget.x_feed.error_title"),
                error.localized_message(state.lang),
                UiAction::SubmitSearch,
                state,
            );
        } else if let Some(profiles) = state.search_results {
            if profiles.is_empty() {
                EmptyState::new(state.lang.text("widget.x_feed.no_search_results"))
                    .icon(Some(IconName::Search))
                    .mount(ctx, results_panel);
            } else {
                let list_h = (panel_h - 140.0).max(DIALOG_ROW_HEIGHT_PX * 2.0);
                self.render_search_results(ctx, results_panel, profiles, list_h, state);
            }
        } else {
            EmptyState::new(state.lang.text("widget.x_feed.search_users"))
                .icon(Some(IconName::Search))
                .mount(ctx, results_panel);
        }

        Some(query_input_node)
    }

    fn render_search_results(
        &mut self,
        ctx: &mut UiContext<'_>,
        results_panel: NodeId,
        profiles: &[XUserProfile],
        viewport_h: f32,
        state: &DialogRenderContext<'_>,
    ) {
        let mut model = VirtualListModel::uniform(
            profiles.len(),
            px(DIALOG_ROW_HEIGHT_PX),
            px(viewport_h.max(DIALOG_ROW_HEIGHT_PX)),
        );
        model.scroll_by(self.results_scroll_y);
        self.results_scroll_y = model.scroll_y.value();

        let on_scroll: Option<ScrollCallback> = {
            let queue = Rc::clone(state.actions);
            let wake = state.dispatcher.clone();
            Some(Rc::new(RefCell::new(move |delta_y: f32| {
                queue
                    .borrow_mut()
                    .push(UiAction::ScrollDialogResults(delta_y));
                wake.wake();
            })))
        };
        let on_scroll_to: Option<ScrollCallback> = {
            let queue = Rc::clone(state.actions);
            let wake = state.dispatcher.clone();
            Some(Rc::new(RefCell::new(move |next_y: f32| {
                queue
                    .borrow_mut()
                    .push(UiAction::SetDialogResultsScrollY(next_y));
                wake.wake();
            })))
        };

        let handle = VirtualList::new(state.lang.text("widget.x_feed.search_users"))
            .separators(true)
            .mount(ctx, results_panel, on_scroll, on_scroll_to);
        self.sync_search_result_rows(ctx, &handle, &model, profiles, state);
        self.results_list_handle = Some(handle);
    }

    fn sync_search_result_rows(
        &self,
        ctx: &mut UiContext<'_>,
        handle: &VirtualListHandle,
        model: &VirtualListModel,
        profiles: &[XUserProfile],
        state: &DialogRenderContext<'_>,
    ) {
        let can_add = state.signed_in && !state.fetching && !state.mutating;

        handle.sync_rows(ctx, model, |ctx, slot, idx| {
            let Some(profile) = profiles.get(idx) else {
                return;
            };
            ctx.set_a11y(
                slot,
                accesskit::Role::ListItem,
                format_smolstr!("{} @{}", profile.display_name, profile.username),
                None,
            );

            let row = ctx.mount_box(
                slot,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(DIALOG_ROW_HEIGHT_PX))
                    .padding(LogicalEdges::xy(px(8.0), px(4.0)))
                    .align_center()
                    .gap(px(8.0), px(0.0))
                    .min_width(px(0.0))
                    .overflow_hidden(),
                ctx.theme.surface_visual(SurfaceRole::FlatRow),
            );

            render_avatar(
                ctx,
                row,
                &profile.avatar_url,
                profile.display_name.as_str(),
                DIALOG_AVATAR_SIZE_PX,
                state.media,
            );

            let text_col = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .flex_shrink(1.0)
                    .gap(px(0.0), px(2.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );

            let top_line = ctx.mount_box(
                text_col,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(5.0), px(0.0))
                    .min_width(px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let mut name_style = ctx
                .theme
                .text_style(TextRole::ControlLabel, ctx.theme.palette.text_primary)
                .with_weight(600);
            name_style.wrap = TextWrap::NoWrap;
            name_style.overflow = TextOverflow::Ellipsis;
            name_style.max_lines = Some(1);
            ctx.mount_text_styled(
                top_line,
                profile.display_name.clone(),
                name_style,
                LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
            );
            if profile.verified {
                Icon::new(IconName::CheckCircle)
                    .icon_size(IconSize::Xs)
                    .color(ctx.theme.palette.accent)
                    .mount(ctx, top_line);
            }
            let mut handle_style = ctx
                .theme
                .text_style(TextRole::Meta, ctx.theme.palette.text_muted);
            handle_style.wrap = TextWrap::NoWrap;
            handle_style.overflow = TextOverflow::Ellipsis;
            handle_style.max_lines = Some(1);
            ctx.mount_text_styled(
                top_line,
                format_smolstr!("@{}", profile.username),
                handle_style,
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_width(px(0.0)),
            );

            let counts_text = format_followers_following(profile, state.lang);
            let mut counts_style = ctx
                .theme
                .text_style(TextRole::Meta, ctx.theme.palette.text_secondary)
                .tabular();
            counts_style.wrap = TextWrap::NoWrap;
            counts_style.overflow = TextOverflow::Ellipsis;
            counts_style.max_lines = Some(1);
            ctx.mount_text_styled(
                text_col,
                counts_text,
                counts_style,
                LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
            );

            let already_monitored = state.selections.is_some_and(|data| {
                data.contains_user_id(profile.x_user_id)
                    || data.contains_username(profile.username.as_str(), state.hints)
            });
            if already_monitored {
                Badge::new(state.lang.text("widget.x_feed.already_monitored"))
                    .tone(BadgeTone::Accent)
                    .mount(ctx, row);
            } else if profile.protected {
                Badge::new(state.lang.text("widget.x_feed.protected"))
                    .tone(BadgeTone::Warning)
                    .mount(ctx, row);
            } else {
                let add_a11y = t!(
                    state.lang.translate(),
                    "widget.x_feed.add_search_result",
                    username = profile.username
                );
                let x_user_id = profile.x_user_id;
                let username = profile.username.clone();
                let queue = Rc::clone(state.actions);
                let wake = state.dispatcher.clone();
                IconButton::new(IconName::Plus, add_a11y)
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Sm)
                    .disabled(!can_add)
                    .mount_with(ctx, row, move || {
                        queue.borrow_mut().push(UiAction::AddAccount {
                            x_user_id,
                            username: username.clone(),
                        });
                        wake.wake();
                    });
            }
        });
    }
}

fn render_centered_loading(ctx: &mut UiContext<'_>, parent: NodeId, message: SmolStr) {
    let box_node = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .fill()
            .align_center()
            .justify_center()
            .gap(px(0.0), px(8.0)),
        VisualStyle::default(),
    );
    BrandLoader::new(px(32.0)).mount(ctx, box_node);
    ctx.mount_text(
        box_node,
        message,
        TextRole::Meta,
        ctx.theme.palette.text_muted,
        LayoutStyle::default(),
    );
}

fn render_retry_empty_state(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    title: SmolStr,
    description: SmolStr,
    action: UiAction,
    state: &DialogRenderContext<'_>,
) {
    let failed_box = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .fill()
            .align_center()
            .justify_center()
            .gap(px(0.0), px(8.0))
            .padding(LogicalEdges::all(px(10.0))),
        VisualStyle::default(),
    );
    EmptyState::new(title)
        .description(description)
        .icon(Some(IconName::AlertTriangle))
        .mount(ctx, failed_box);
    let queue = Rc::clone(state.actions);
    let wake = state.dispatcher.clone();
    Button::new(state.lang.text("common.retry"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .mount_with(ctx, failed_box, move || {
            queue.borrow_mut().push(action.clone());
            wake.wake();
        });
}

fn root_window_size(ctx: &UiContext<'_>) -> (f32, f32) {
    let vp = ctx.window.viewport();
    (vp.width.value().max(360.0), vp.height.value().max(260.0))
}
