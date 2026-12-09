use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::t_smol;
use market_participants_connector::market::prediction::PredictionEventsRequest;
use market_participants_model::{
    identifier::VenueId,
    prediction::{PredictionEventCard, PredictionEventRef, PredictionEventsPage},
};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    interaction::PopupId,
    math::{LogicalEdges, px},
    platform::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::{TextOverflow, TextWrap},
    tree::{FocusPolicy, NodeId},
};
use ui_kit::{controls::virtual_list::ScrollCallback, kit::wire_click_handler, prelude::*};
use widget::services::LanguageState;

use crate::{
    chart::fraction_to_percent,
    model::{PredictionMarketError, format_venue_name, truncate_chars},
};

const EVENT_ROW_HEIGHT: f32 = 48.0;
const DIALOG_PAGE_SIZE: u16 = 24;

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
    scrim_node: NodeId,
    body_slot: NodeId,
    popup_id: PopupId,
    search_text_node: Option<NodeId>,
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
        }
    }

    pub fn current_request(&self) -> PredictionEventsRequest {
        let trimmed = self.search_query.trim();
        let search = (!trimmed.is_empty()).then(|| SmolStr::new(trimmed));
        PredictionEventsRequest::first(self.active_venue)
            .category(self.active_category.clone())
            .search(search)
            .cursor(self.current_cursor.clone())
            .page_size(DIALOG_PAGE_SIZE)
    }

    pub fn set_loading(&mut self) {
        self.page_state = DialogPageState::Loading;
        self.list_scroll_y = 0.0;
        self.body_dirty = true;
    }

    pub fn accept_page(&mut self, page: PredictionEventsPage) {
        self.page_state = DialogPageState::Ready(page);
        self.list_scroll_y = 0.0;
        self.body_dirty = true;
    }

    pub fn fail(&mut self, error: PredictionMarketError) {
        self.page_state = DialogPageState::Failed(error);
        self.body_dirty = true;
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
        self.body_dirty = true;
    }

    pub fn mark_presentation_dirty(&mut self) {
        self.shell_dirty = true;
        self.body_dirty = true;
    }

    pub fn close(&mut self, ui: &mut UiContext<'_>) {
        let Some(mounted) = self.mounted.take() else {
            return;
        };
        mounted.ignore_dismiss.set(true);
        ui.window.interaction.popups.close(mounted.popup_id);
        if ui.window.tree.is_alive(mounted.scrim_node) {
            remove_subtree_and_cache(ui, mounted.scrim_node);
        }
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
            .is_some_and(|node| ui.window.interaction.focus.focused() == Some(node));

        if needs_shell {
            self.close(ui);
            let win_w = ui.window.viewport.width.value().max(320.0);
            let dialog_w = (win_w - 40.0).clamp(320.0, 580.0);

            let cancel_q = Rc::clone(actions);
            let cancel_wake = dispatcher.clone();
            let ignore_dismiss = Rc::new(Cell::new(false));
            let dismiss_flag = Rc::clone(&ignore_dismiss);
            let dismiss_q = Rc::clone(actions);
            let dismiss_wake = dispatcher.clone();

            let root = ui.root();
            let (scrim_node, body_slot, popup_id) =
                Dialog::new(lang.text("widget.prediction_market.select_event"))
                    .width(px(dialog_w))
                    .cancel_label(lang.text("common.cancel"))
                    .show_confirm(false)
                    .dismissible(true)
                    .mount_with(
                        ui,
                        root,
                        || {},
                        move || {
                            cancel_q.borrow_mut().push(DialogAction::Close);
                            cancel_wake.wake();
                        },
                        Some(Box::new(move |_| {
                            if !dismiss_flag.get() {
                                dismiss_q.borrow_mut().push(DialogAction::Close);
                                dismiss_wake.wake();
                            }
                        })),
                    );
            clear_layout_cache_recursive(ui, scrim_node);

            self.mounted = Some(MountedDialog {
                scrim_node,
                body_slot,
                popup_id,
                search_text_node: None,
                ignore_dismiss,
            });
            self.shell_dirty = false;
            self.body_dirty = true;
        }

        if self.body_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            if !needs_shell {
                restore_focus = mounted
                    .search_text_node
                    .is_some_and(|node| ui.window.interaction.focus.focused() == Some(node));
            }
            let body_slot = mounted.body_slot;
            let search_node =
                self.render_body(ui, body_slot, restore_focus, actions, dispatcher, lang);
            if let Some(mounted) = self.mounted.as_mut() {
                mounted.search_text_node = search_node;
            }
            if restore_focus && let Some(node) = search_node {
                ui.window
                    .interaction
                    .focus
                    .focus(&ui.window.tree, node, false);
            }
            self.body_dirty = false;
        }
    }

    fn render_body(
        &mut self,
        ui: &mut UiContext<'_>,
        body_slot: NodeId,
        search_focused: bool,
        actions: &DialogActionQueue,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) -> Option<NodeId> {
        clear_children_and_cache(ui, body_slot);

        let win_h = ui.window.viewport.height.value().max(320.0);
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
        let (_, search_text_node) = TextInput::new(self.search_query.clone())
            .placeholder(placeholder.clone())
            .leading_icon(IconName::Search)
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

        let list_panel = SunkenBox::new()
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
                Spinner::new(px(18.0)).mount(ui, loading);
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
                    .tone(ButtonTone::Glass)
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

                    let selected = self.selected_event.clone();
                    VirtualList::new(lang.text("widget.prediction_market.select_event"))
                        .separators(false)
                        .mount(ui, list_panel, &model, scroll_cb, |ui, slot, idx| {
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
            ui.mount_text(
                pager,
                t_smol!(
                    lang.translate(),
                    "prediction_selector.page",
                    page = page_num
                ),
                TextRole::Micro,
                ui.theme.palette.text_muted,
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
        Some(search_text_node)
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
            .with_radius(ui.theme.radius.control)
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
        TextRole::Label,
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
        TextRole::Micro,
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

pub fn clear_layout_cache_recursive(ui: &mut UiContext<'_>, root: NodeId) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        ui.window.layout.clear_cache(node);
        let mut child = ui.window.tree.first_child(node);
        while let Some(c) = child {
            stack.push(c);
            child = ui.window.tree.next_sibling(c);
        }
    }
}

pub fn remove_subtree_and_cache(ui: &mut UiContext<'_>, root: NodeId) {
    let mut stack = vec![root];
    let mut removed = Vec::with_capacity(16);
    while let Some(node) = stack.pop() {
        removed.push(node);
        let mut child = ui.window.tree.first_child(node);
        while let Some(c) = child {
            stack.push(c);
            child = ui.window.tree.next_sibling(c);
        }
    }
    ui.window.remove_node(root);
    for node in removed {
        ui.window.layout.clear_cache(node);
    }
}

pub fn clear_children_and_cache(ui: &mut UiContext<'_>, parent: NodeId) {
    let children: Vec<NodeId> = ui.window.tree.children(parent).collect();
    for child in children {
        remove_subtree_and_cache(ui, child);
    }
    ui.window.layout.clear_cache(parent);
}
