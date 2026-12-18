use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use market_model::{
    prediction::{
        PredictionEventCard, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
    },
    venue::VenueId,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    controls::{
        button::{Button, ButtonTone},
        feedback::{Badge, BadgeTone, BrandLoader},
        input::SearchInput,
        overlay::{ModalHandle, ModalPreset, ModalShell},
        scrollbar::OverlayScrollbarHandle,
        virtual_list::{ScrollCallback, VirtualList, VirtualListHandle, VirtualListModel},
    },
    interaction::{EventPhase, Propagation},
    kit::{
        context::UiContext,
        icon::IconName,
        interactive::wire_click_handler,
        surface::{ContentBox, EmptyState},
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    chart::fraction_to_percent,
    model::{PredictionMarketError, format_venue_name, truncate_chars},
};

const EVENT_ROW_HEIGHT: f32 = 48.0;
const DIALOG_PAGE_SIZE: usize = 24;

#[derive(Clone, Debug)]
pub enum DialogAction {
    Close,
    SelectVenue(VenueId),
    SelectCategory(Option<SmolStr>),
    SearchChanged(SmolStr),
    PrevPage,
    NextPage,
    Retry,
    ScrollList(f32),
    SetScrollY(f32),
    PickEvent {
        event: PredictionEventRef,
        title: SmolStr,
    },
}

pub type DialogActionQueue = Rc<RefCell<Vec<DialogAction>>>;

pub enum DialogPageState {
    Loading,
    Ready(PredictionEventsPage),
    Failed(PredictionMarketError),
}

struct MountedDialog {
    handle: ModalHandle,
    search_text_node: Option<NodeId>,
    list_panel: Option<NodeId>,
    list_handle: Option<VirtualListHandle>,
    last_list_h: f32,
    ignore_dismiss: Rc<Cell<bool>>,
}

pub struct PredictionEventDialog {
    venues: Vec<VenueId>,
    active_venue: VenueId,
    active_category: Option<SmolStr>,
    search_query: SmolStr,
    cursor_stack: Vec<Option<SmolStr>>,
    current_cursor: Option<SmolStr>,
    selected_event: Option<PredictionEventRef>,
    page_state: DialogPageState,
    list_scroll_y: f32,
    mounted: Option<MountedDialog>,
    shell_dirty: bool,
    body_dirty: bool,
    list_scroll_dirty: bool,
}

impl PredictionEventDialog {
    pub fn new(
        venues: Vec<VenueId>,
        initial_venue: VenueId,
        selected_event: Option<PredictionEventRef>,
    ) -> Self {
        let active_venue = if venues.contains(&initial_venue) {
            initial_venue
        } else {
            venues.first().copied().unwrap_or(initial_venue)
        };
        Self {
            venues,
            active_venue,
            active_category: None,
            search_query: SmolStr::new_static(""),
            cursor_stack: Vec::new(),
            current_cursor: None,
            selected_event,
            page_state: DialogPageState::Loading,
            list_scroll_y: 0.0,
            mounted: None,
            shell_dirty: true,
            body_dirty: true,
            list_scroll_dirty: false,
        }
    }

    pub fn list_scrollbar(&self) -> Option<&OverlayScrollbarHandle> {
        self.mounted
            .as_ref()
            .and_then(|m| m.list_handle.as_ref())
            .map(|h| h.scrollbar())
    }

    pub const fn list_scroll_y(&self) -> f32 {
        self.list_scroll_y
    }

    pub fn current_request(&self) -> PredictionEventsQuery {
        let trimmed = self.search_query.trim();
        let search = (!trimmed.is_empty()).then(|| SmolStr::new(trimmed));
        PredictionEventsQuery {
            venue: self.active_venue,
            category: self.active_category.clone(),
            search,
            cursor: self.current_cursor.clone(),
            page_size: DIALOG_PAGE_SIZE,
        }
    }

    pub fn set_loading(&mut self) {
        self.page_state = DialogPageState::Loading;
        self.list_scroll_y = 0.0;
        self.body_dirty = true;
        self.list_scroll_dirty = false;
    }

    pub fn accept_page(&mut self, page: PredictionEventsPage) {
        self.page_state = DialogPageState::Ready(page);
        self.list_scroll_y = 0.0;
        self.body_dirty = true;
        self.list_scroll_dirty = false;
    }

    pub fn fail(&mut self, error: PredictionMarketError) {
        self.page_state = DialogPageState::Failed(error);
        self.body_dirty = true;
        self.list_scroll_dirty = false;
    }

    pub fn select_venue(&mut self, venue: VenueId) -> bool {
        if self.active_venue == venue || !self.venues.contains(&venue) {
            return false;
        }
        self.active_venue = venue;
        self.active_category = None;
        self.cursor_stack.clear();
        self.current_cursor = None;
        self.set_loading();
        true
    }

    pub fn select_category(&mut self, category: Option<SmolStr>) -> bool {
        if self.active_category == category {
            return false;
        }
        self.active_category = category;
        self.cursor_stack.clear();
        self.current_cursor = None;
        self.set_loading();
        true
    }

    pub fn set_search(&mut self, query: SmolStr) -> bool {
        if self.search_query == query {
            return false;
        }
        self.search_query = query;
        self.cursor_stack.clear();
        self.current_cursor = None;
        self.set_loading();
        true
    }

    pub fn next_page(&mut self) -> bool {
        let next_cursor = match &self.page_state {
            DialogPageState::Ready(page) => page.next_cursor.clone(),
            _ => None,
        };
        let Some(next) = next_cursor else {
            return false;
        };
        let prev = self.current_cursor.take();
        self.cursor_stack.push(prev);
        self.current_cursor = Some(next);
        self.set_loading();
        true
    }

    pub fn prev_page(&mut self) -> bool {
        let Some(prev) = self.cursor_stack.pop() else {
            return false;
        };
        self.current_cursor = prev;
        self.set_loading();
        true
    }

    pub fn scroll_list(&mut self, delta_y: f32) {
        self.list_scroll_y = (self.list_scroll_y + delta_y).max(0.0);
        self.list_scroll_dirty = true;
    }

    pub fn set_scroll_y(&mut self, y: f32) {
        self.list_scroll_y = y.max(0.0);
        self.list_scroll_dirty = true;
    }

    pub fn mark_presentation_dirty(&mut self) {
        self.shell_dirty = true;
        self.body_dirty = true;
        self.list_scroll_dirty = false;
    }

    pub fn close(&mut self, ui: &mut UiContext<'_>) {
        let Some(mounted) = self.mounted.take() else {
            return;
        };
        mounted.ignore_dismiss.set(true);
        ui.window.close_overlay_immediately(mounted.handle.id());
        ui.window.mark_scene_dirty();
    }

    pub fn sync_ui(
        &mut self,
        ui: &mut UiContext<'_>,
        actions: &DialogActionQueue,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) {
        let needs_shell = self.mounted.is_none() || self.shell_dirty;
        let mut restore_focus = self
            .mounted
            .as_ref()
            .and_then(|m| m.search_text_node)
            .is_some_and(|node| ui.window.focused_node() == Some(node));

        if needs_shell {
            self.close(ui);
            let win_w = ui.window.viewport().width.value().max(520.0);
            let dialog_w = (win_w - 40.0).clamp(520.0, 640.0);

            let ignore_dismiss = Rc::new(Cell::new(false));
            let dismiss_flag = Rc::clone(&ignore_dismiss);
            let dismiss_q = Rc::clone(actions);
            let dismiss_wake = dispatcher.clone();

            let handle = ModalShell::new(lang.text("widget.prediction_market.select_event"))
                .preset(ModalPreset::Form)
                .width(px(dialog_w))
                .show_footer(true)
                .dismissible(true)
                .mount(
                    ui,
                    Some(Box::new(move |_, _| {
                        if !dismiss_flag.get() {
                            dismiss_q.borrow_mut().push(DialogAction::Close);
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
                    .mount_with(ui, footer, move || cf.set(true));
                ui.window
                    .on_event(cancel_btn.root(), EventPhase::Target, move |_, win| {
                        if cancel_flag.replace(false) {
                            win.dismiss_overlay(pid);
                        }
                        Propagation::Continue
                    });
            }
            clear_layout_cache_recursive(ui, handle.scrim());

            self.mounted = Some(MountedDialog {
                handle,
                search_text_node: None,
                list_panel: None,
                list_handle: None,
                last_list_h: 0.0,
                ignore_dismiss,
            });
            self.shell_dirty = false;
            self.body_dirty = true;
            self.list_scroll_dirty = false;
        }

        if let Some(mounted) = self.mounted.as_ref()
            && !self.body_dirty
            && let Some(panel) = mounted.list_panel
            && let Some(handle) = mounted.list_handle.as_ref()
        {
            if !ui.window.is_alive(handle.root()) {
                self.body_dirty = true;
            } else if let Some(geom) = ui.window.node_geometry(panel) {
                let h = geom.world_rect.size.height.value();
                if h > 8.0 && (h - mounted.last_list_h).abs() > 0.5 {
                    self.list_scroll_dirty = true;
                }
            }
        }

        if self.body_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            if !needs_shell {
                restore_focus = mounted
                    .search_text_node
                    .is_some_and(|node| ui.window.focused_node() == Some(node));
            }
            let body_slot = mounted.handle.body();
            let (search_node, list_panel, list_handle, last_list_h) =
                self.render_body(ui, body_slot, restore_focus, actions, dispatcher, lang);
            if let Some(mounted) = self.mounted.as_mut() {
                mounted.search_text_node = search_node;
                mounted.list_panel = list_panel;
                mounted.list_handle = list_handle;
                mounted.last_list_h = last_list_h;
            }
            if restore_focus && let Some(node) = search_node {
                ui.window.focus_node(node, false);
            }
            self.body_dirty = false;
            self.list_scroll_dirty = false;
        } else if self.list_scroll_dirty {
            self.sync_ready_list(ui, actions, dispatcher);
            self.list_scroll_dirty = false;
        }
    }

    fn sync_ready_list(
        &mut self,
        ui: &mut UiContext<'_>,
        actions: &DialogActionQueue,
        dispatcher: &Dispatcher,
    ) {
        let Some(mounted) = self.mounted.as_mut() else {
            return;
        };
        let (Some(panel), Some(handle)) = (mounted.list_panel, mounted.list_handle.as_ref()) else {
            return;
        };
        if !ui.window.is_alive(handle.root()) {
            self.body_dirty = true;
            return;
        }
        let DialogPageState::Ready(page) = &self.page_state else {
            return;
        };
        if page.events.is_empty() {
            return;
        }
        let win_h = ui.window.viewport().height.value().max(320.0);
        let panel_h = (win_h - 210.0).clamp(180.0, 380.0);
        let fallback_h = (panel_h - 100.0).max(EVENT_ROW_HEIGHT * 2.0);
        let list_h = ui
            .window
            .node_geometry(panel)
            .map(|g| g.world_rect.size.height.value())
            .filter(|&h| h > 8.0)
            .unwrap_or(fallback_h);
        mounted.last_list_h = list_h;

        let events = page.events.clone();
        let mut model = VirtualListModel::uniform(events.len(), px(EVENT_ROW_HEIGHT), px(list_h));
        model.scroll_by(self.list_scroll_y);
        self.list_scroll_y = model.scroll_y.value();
        let selected = self.selected_event.clone();
        handle.sync_rows(ui, &model, |ui, slot, idx| {
            if let Some(card) = events.get(idx) {
                mount_event_card_row(
                    ui,
                    slot,
                    card,
                    selected.as_ref() == Some(&card.event),
                    actions,
                    dispatcher,
                );
            }
        });
        clear_layout_cache_recursive(ui, handle.root());
    }

    fn render_body(
        &mut self,
        ui: &mut UiContext<'_>,
        body_slot: NodeId,
        search_focused: bool,
        actions: &DialogActionQueue,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) -> (
        Option<NodeId>,
        Option<NodeId>,
        Option<VirtualListHandle>,
        f32,
    ) {
        if let Some(mounted) = self.mounted.as_mut() {
            mounted.list_panel = None;
            mounted.list_handle = None;
            mounted.last_list_h = 0.0;
        }
        clear_children_and_cache(ui, body_slot);

        let win_h = ui.window.viewport().height.value().max(320.0);
        let panel_h = (win_h - 210.0).clamp(180.0, 380.0);

        let container = ui.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(panel_h))
                .gap(px(0.0), px(8.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        if self.venues.len() > 1 {
            let venue_row = ui.mount_box(
                container,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .flex_shrink(0.0)
                    .align_center()
                    .gap(px(4.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            for &venue in &self.venues {
                let is_active = venue == self.active_venue;
                let q = Rc::clone(actions);
                let wake = dispatcher.clone();
                Button::new(format_venue_name(venue, lang))
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .active(is_active)
                    .mount_with(ui, venue_row, move || {
                        q.borrow_mut().push(DialogAction::SelectVenue(venue));
                        wake.wake();
                    });
            }
        }

        let placeholder = lang.text("prediction_selector.search_placeholder");
        let search_q = Rc::clone(actions);
        let search_wake = dispatcher.clone();
        let search_handle = SearchInput::new(self.search_query.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .a11y_label(placeholder)
            .focused(search_focused)
            .mount_with(
                ui,
                container,
                move |next| {
                    search_q
                        .borrow_mut()
                        .push(DialogAction::SearchChanged(next));
                    search_wake.wake();
                },
                |_submitted| {},
            );
        let search_text_node = search_handle.text_node();

        if let DialogPageState::Ready(page) = &self.page_state
            && !page.categories.is_empty()
        {
            let cat_row = ui.mount_box(
                container,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .flex_shrink(0.0)
                    .align_center()
                    .gap(px(4.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let all_q = Rc::clone(actions);
            let all_wake = dispatcher.clone();
            Button::new(lang.text("prediction_selector.all"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .active(self.active_category.is_none())
                .mount_with(ui, cat_row, move || {
                    all_q.borrow_mut().push(DialogAction::SelectCategory(None));
                    all_wake.wake();
                });

            for cat in page.categories.iter().take(5) {
                let is_active = self.active_category.as_ref() == Some(&cat.key);
                let key = cat.key.clone();
                let q = Rc::clone(actions);
                let wake = dispatcher.clone();
                Button::new(truncate_chars(&cat.label, 14))
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .active(is_active)
                    .mount_with(ui, cat_row, move || {
                        q.borrow_mut()
                            .push(DialogAction::SelectCategory(Some(key.clone())));
                        wake.wake();
                    });
            }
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
            .mount(ui, container);

        let has_prev = !self.cursor_stack.is_empty();
        let has_next = match &self.page_state {
            DialogPageState::Ready(page) => page.next_cursor.is_some(),
            _ => false,
        };
        let list_h = (panel_h - 100.0).max(EVENT_ROW_HEIGHT * 2.0);
        let mut mounted_list: Option<VirtualListHandle> = None;

        match &self.page_state {
            DialogPageState::Loading => {
                let loading = ui.mount_box(
                    list_panel,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center()
                        .gap(px(0.0), px(8.0)),
                    VisualStyle::default(),
                );
                BrandLoader::new(px(32.0)).mount(ui, loading);
                ui.mount_text(
                    loading,
                    lang.text("common.loading"),
                    TextRole::Meta,
                    ui.theme.palette.text_muted,
                    LayoutStyle::default(),
                );
            }
            DialogPageState::Failed(error) => {
                let failed = ui.mount_box(
                    list_panel,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center()
                        .gap(px(0.0), px(8.0))
                        .padding(LogicalEdges::all(px(12.0))),
                    VisualStyle::default(),
                );
                EmptyState::new(error.localized_message(lang))
                    .icon(Some(IconName::AlertTriangle))
                    .mount(ui, failed);
                let retry_q = Rc::clone(actions);
                let retry_wake = dispatcher.clone();
                Button::new(lang.text("common.retry"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Sm)
                    .mount_with(ui, failed, move || {
                        retry_q.borrow_mut().push(DialogAction::Retry);
                        retry_wake.wake();
                    });
            }
            DialogPageState::Ready(page) => {
                if page.events.is_empty() {
                    EmptyState::new(lang.text("prediction_selector.no_matching_events"))
                        .icon(Some(IconName::Search))
                        .mount(ui, list_panel);
                } else {
                    let events = page.events.clone();
                    let mut model =
                        VirtualListModel::uniform(events.len(), px(EVENT_ROW_HEIGHT), px(list_h));
                    model.scroll_by(self.list_scroll_y);
                    self.list_scroll_y = model.scroll_y.value();

                    let scroll_cb: Option<ScrollCallback> = {
                        let q = Rc::clone(actions);
                        let wake = dispatcher.clone();
                        Some(Rc::new(RefCell::new(move |delta_y: f32| {
                            q.borrow_mut().push(DialogAction::ScrollList(delta_y));
                            wake.wake();
                        })))
                    };
                    let scroll_to_cb: Option<ScrollCallback> = {
                        let q = Rc::clone(actions);
                        let wake = dispatcher.clone();
                        Some(Rc::new(RefCell::new(move |y: f32| {
                            q.borrow_mut().push(DialogAction::SetScrollY(y));
                            wake.wake();
                        })))
                    };

                    let selected = self.selected_event.clone();
                    let handle =
                        VirtualList::new(lang.text("widget.prediction_market.select_event"))
                            .separators(false)
                            .mount(ui, list_panel, scroll_cb, scroll_to_cb);
                    handle.sync_rows(ui, &model, |ui, slot, idx| {
                        if let Some(card) = events.get(idx) {
                            mount_event_card_row(
                                ui,
                                slot,
                                card,
                                selected.as_ref() == Some(&card.event),
                                actions,
                                dispatcher,
                            );
                        }
                    });
                    mounted_list = Some(handle);
                }
            }
        }

        if has_prev || has_next {
            let pager = ui.mount_box(
                container,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .flex_shrink(0.0)
                    .align_center()
                    .justify_between(),
                VisualStyle::default(),
            );
            let prev_q = Rc::clone(actions);
            let prev_wake = dispatcher.clone();
            Button::new(lang.text("prediction_selector.previous"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .disabled(!has_prev)
                .mount_with(ui, pager, move || {
                    prev_q.borrow_mut().push(DialogAction::PrevPage);
                    prev_wake.wake();
                });

            let page_num = self.cursor_stack.len() + 1;
            let page_style = ui
                .theme
                .text_style(TextRole::Meta, ui.theme.palette.text_muted)
                .tabular();
            ui.mount_text_styled(
                pager,
                i18n::t!(
                    lang.translate(),
                    "prediction_selector.page",
                    page = page_num
                ),
                page_style,
                LayoutStyle::default(),
            );

            let next_q = Rc::clone(actions);
            let next_wake = dispatcher.clone();
            Button::new(lang.text("prediction_selector.next"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .disabled(!has_next)
                .mount_with(ui, pager, move || {
                    next_q.borrow_mut().push(DialogAction::NextPage);
                    next_wake.wake();
                });
        }

        clear_layout_cache_recursive(ui, body_slot);
        let list_panel_opt = mounted_list.is_some().then_some(list_panel);
        (Some(search_text_node), list_panel_opt, mounted_list, list_h)
    }
}

fn mount_event_card_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    card: &PredictionEventCard,
    is_selected: bool,
    actions: &DialogActionQueue,
    dispatcher: &Dispatcher,
) {
    let palette = ui.theme.palette;
    let visual = if is_selected {
        VisualStyle::default()
            .with_background(palette.accent_soft)
            .with_radius(ui.theme.radius.base)
            .with_border(px(1.0), palette.accent_border)
    } else {
        ui.theme.surface_visual(SurfaceRole::FlatRow)
    };

    let row = ui.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .height(px(EVENT_ROW_HEIGHT))
            .padding(LogicalEdges::xy(px(8.0), px(4.0)))
            .justify_center()
            .gap(px(0.0), px(3.0))
            .overflow_hidden(),
        visual,
    );
    ui.set_a11y(
        row,
        accesskit::Role::ListItem,
        card.title.clone(),
        Some(card.category.label.clone()),
    );
    ui.set_focusable(row, FocusPolicy::TabStop);
    ui.set_cursor(row, Cursor::Pointer);

    let event_ref = card.event.clone();
    let title_for_pick = card.title.clone();
    let q = Rc::clone(actions);
    let wake = dispatcher.clone();
    wire_click_handler(ui, row, false, move || {
        q.borrow_mut().push(DialogAction::PickEvent {
            event: event_ref.clone(),
            title: title_for_pick.clone(),
        });
        wake.wake();
    });

    let top = ui.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let mut title_style = ui.theme.text_style(
        TextRole::ControlLabel,
        if is_selected {
            palette.accent
        } else {
            palette.text_primary
        },
    );
    title_style.wrap = TextWrap::NoWrap;
    title_style.overflow = TextOverflow::Ellipsis;
    title_style.max_lines = Some(1);
    ui.mount_text_styled(
        top,
        card.title.clone(),
        title_style,
        LayoutStyle::default()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .flex_shrink(1.0),
    );

    let cat_text = truncate_chars(&card.category.label, 12);
    ui.mount_text(
        top,
        cat_text,
        TextRole::Meta,
        palette.text_muted,
        LayoutStyle::default().flex_shrink(0.0),
    );

    if !card.options.is_empty() {
        let bottom = ui.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        for opt in card.options.iter().take(3) {
            let opt_label = truncate_chars(&opt.label, 12);
            let pill_text = match opt.probability {
                Some(prob) => {
                    format_smolstr!("{opt_label} {:.0}%", fraction_to_percent(prob))
                }
                None => opt_label,
            };
            Badge::new(pill_text)
                .tone(BadgeTone::Neutral)
                .mount(ui, bottom);
        }
    }
}

pub fn clear_layout_cache_recursive(ui: &mut UiContext<'_>, _root: NodeId) {
    let root = ui.root();
    ui.window.mark_layout_dirty(root);
}

pub fn remove_subtree_and_cache(ui: &mut UiContext<'_>, root: NodeId) {
    ui.window.remove_node(root);
}

pub fn clear_children_and_cache(ui: &mut UiContext<'_>, parent: NodeId) {
    ui.clear_children(parent);
}
