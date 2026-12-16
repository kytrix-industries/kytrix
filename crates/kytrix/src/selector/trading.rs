use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{Locale, Translate};
use market_model::{
    CatalogSnapshot, InstrumentKind, InstrumentSelection, ListingInfo, ListingStatus,
    ScopeDescriptor, VenueId, VenueRoute,
};
use nucleo::{
    Config as MatcherConfig, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonTone},
        feedback::{Badge, BadgeTone},
        input::{SearchInput, SearchInputHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        interactive::wire_click_handler,
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, LogicalSize, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};
use widget::{
    descriptor::InstrumentCapabilitySpec,
    services::{InstrumentPickedCallback, InstrumentPickerRequest},
};

use crate::app::services::venue_display_name;

const MODAL_WIDTH: f32 = 760.0;
const MODAL_HEIGHT: f32 = 520.0;
const LEFT_PANE_WIDTH: f32 = 188.0;
const ROW_HEIGHT: f32 = 26.0;
const VISIBLE_ROWS: usize = 14;

#[derive(Clone, Debug)]
enum TradingAction {
    SelectScope(VenueRoute),
    QueryChanged(SmolStr),
    SelectIndex(usize),
    ConfirmIndex(usize),
    MoveSelection(isize),
    ScrollRows(f32),
    ScrollScopes(f32),
    Confirm,
    Cancel,
}

type TradingActionQueue = Rc<RefCell<Vec<TradingAction>>>;

pub struct TradingSelector {
    request: InstrumentPickerRequest,
    catalog: Arc<CatalogSnapshot>,
    translate: Translate,
    offered_scopes: Vec<ScopeDescriptor>,
    active_scope: Option<VenueRoute>,
    query: SmolStr,
    matcher: Matcher,
    filtered: Vec<ListingInfo>,
    selected_index: Option<usize>,
    scroll_offset: usize,
    scope_scroll_offset: usize,
    on_pick: Option<InstrumentPickedCallback>,
    closed: bool,
    dirty: bool,
    mounted_modal: Option<ModalHandle>,
    left_pane: Option<NodeId>,
    search_input: Option<SearchInputHandle>,
    list_host: Option<NodeId>,
    last_theme_config: Option<ThemeConfig>,
    last_locale: Option<Locale>,
    last_viewport: LogicalSize,
    has_mounted_once: bool,
    actions: TradingActionQueue,
}

impl TradingSelector {
    pub fn new(
        request: InstrumentPickerRequest,
        catalog: Arc<CatalogSnapshot>,
        tr: Translate,
        on_pick: InstrumentPickedCallback,
    ) -> Self {
        let offered_scopes = compute_offered_scopes(&catalog, request.capability);
        let active_scope = request
            .current
            .as_ref()
            .map(|sel| &sel.listing.route)
            .filter(|route| offered_scopes.iter().any(|scope| &scope.route == *route))
            .cloned()
            .or_else(|| offered_scopes.first().map(|scope| scope.route.clone()));

        let mut selector = Self {
            request,
            catalog,
            translate: tr,
            offered_scopes,
            active_scope,
            query: SmolStr::new_static(""),
            matcher: Matcher::new(MatcherConfig::DEFAULT),
            filtered: Vec::new(),
            selected_index: None,
            scroll_offset: 0,
            scope_scroll_offset: 0,
            on_pick: Some(on_pick),
            closed: false,
            dirty: true,
            mounted_modal: None,
            left_pane: None,
            search_input: None,
            list_host: None,
            last_theme_config: None,
            last_locale: None,
            last_viewport: LogicalSize::ZERO,
            has_mounted_once: false,
            actions: Rc::new(RefCell::new(Vec::with_capacity(8))),
        };
        selector.recompute_filtered(true);
        selector
    }

    pub fn set_query(&mut self, q: SmolStr) {
        if self.query == q {
            return;
        }
        self.query = q;
        self.scroll_offset = 0;
        self.recompute_filtered(false);
        self.dirty = true;
    }

    pub fn select_scope(&mut self, route: VenueRoute) {
        if self.active_scope.as_ref() == Some(&route) {
            return;
        }
        if !self.offered_scopes.iter().any(|scope| scope.route == route) {
            return;
        }
        self.active_scope = Some(route);
        self.scroll_offset = 0;
        let preserve_current = self.query.trim().is_empty();
        self.recompute_filtered(preserve_current);
        self.dirty = true;
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.filtered.is_empty() {
            self.selected_index = None;
            self.scroll_offset = 0;
            return;
        }
        let max_idx = self.filtered.len() - 1;
        let next = match self.selected_index {
            Some(cur) => {
                if delta >= 0 {
                    cur.saturating_add(delta as usize).min(max_idx)
                } else {
                    cur.saturating_sub(delta.unsigned_abs())
                }
            }
            None => {
                if delta >= 0 {
                    0
                } else {
                    max_idx
                }
            }
        };
        if self.selected_index != Some(next) {
            self.selected_index = Some(next);
            self.ensure_selected_visible();
            self.dirty = true;
        }
    }

    pub fn filtered_listings(&self) -> &[ListingInfo] {
        &self.filtered
    }

    pub fn selected_listing(&self) -> Option<&ListingInfo> {
        self.selected_index.and_then(|idx| self.filtered.get(idx))
    }

    pub fn confirm(&mut self) -> Option<InstrumentSelection> {
        let listing = self.selected_listing()?;
        let selection = InstrumentSelection::new(listing.key.clone());
        self.closed = true;
        self.dirty = true;
        if let Some(callback) = self.on_pick.take() {
            callback(selection.clone());
        }
        Some(selection)
    }

    pub fn cancel(&mut self) {
        self.on_pick.take();
        self.closed = true;
        self.dirty = true;
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn query(&self) -> &SmolStr {
        &self.query
    }

    pub fn active_scope(&self) -> Option<&VenueRoute> {
        self.active_scope.as_ref()
    }

    pub fn offered_scopes(&self) -> &[ScopeDescriptor] {
        &self.offered_scopes
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected_index
    }

    pub fn selection_summary(&self) -> SmolStr {
        if let Some(listing) = self.selected_listing() {
            let venue_name = venue_display_name(listing.key.route.venue, &self.translate);
            let scope_name = scope_display_label(&listing.key.route, &self.translate);
            format_smolstr!("{} · {venue_name} / {scope_name}", listing.display_name)
        } else {
            self.translate.text("shell.selector.no_instruments")
        }
    }

    pub fn mounted_node(&self) -> Option<NodeId> {
        self.mounted_modal.as_ref().map(ModalHandle::scrim)
    }

    pub fn mounted_modal(&self) -> Option<NodeId> {
        self.mounted_modal.as_ref().map(ModalHandle::panel)
    }

    pub fn mounted_overlay(&self) -> Option<PopupId> {
        self.mounted_modal.as_ref().map(ModalHandle::id)
    }

    pub fn update_catalog(&mut self, catalog: Arc<CatalogSnapshot>) {
        if self.catalog.generation() == catalog.generation() {
            return;
        }
        let previous_key = self.selected_listing().map(|l| l.key.clone());
        self.catalog = catalog;
        self.offered_scopes = compute_offered_scopes(&self.catalog, self.request.capability);
        let keep_active = self
            .active_scope
            .as_ref()
            .is_some_and(|route| self.offered_scopes.iter().any(|s| &s.route == route));
        if !keep_active {
            self.active_scope = self
                .request
                .current
                .as_ref()
                .map(|sel| &sel.listing.route)
                .filter(|route| self.offered_scopes.iter().any(|s| &s.route == *route))
                .cloned()
                .or_else(|| self.offered_scopes.first().map(|s| s.route.clone()));
        }
        self.recompute_filtered(false);
        if let Some(key) = previous_key
            && let Some(pos) = self.filtered.iter().position(|item| item.key == key)
        {
            self.selected_index = Some(pos);
            self.ensure_selected_visible();
        }
        self.dirty = true;
    }

    pub fn handle_key(&mut self, code: KeyCode) -> bool {
        if self.closed {
            return false;
        }
        match code {
            KeyCode::ArrowDown => {
                self.move_selection(1);
                true
            }
            KeyCode::ArrowUp => {
                self.move_selection(-1);
                true
            }
            KeyCode::PageDown => {
                self.move_selection(VISIBLE_ROWS as isize);
                true
            }
            KeyCode::PageUp => {
                self.move_selection(-(VISIBLE_ROWS as isize));
                true
            }
            KeyCode::Enter => {
                let _ = self.confirm();
                true
            }
            KeyCode::Escape => {
                self.cancel();
                true
            }
            _ => false,
        }
    }

    pub fn drain_ui_actions(&mut self) -> bool {
        let pending: Vec<TradingAction> = self.actions.borrow_mut().drain(..).collect();
        if pending.is_empty() {
            return false;
        }
        for action in pending {
            if self.closed {
                break;
            }
            match action {
                TradingAction::SelectScope(route) => {
                    self.select_scope(route);
                }
                TradingAction::QueryChanged(next) => {
                    self.set_query(next);
                }
                TradingAction::SelectIndex(idx) => {
                    if idx < self.filtered.len() && self.selected_index != Some(idx) {
                        self.selected_index = Some(idx);
                        self.ensure_selected_visible();
                        self.dirty = true;
                    }
                }
                TradingAction::ConfirmIndex(idx) => {
                    if idx < self.filtered.len() {
                        self.selected_index = Some(idx);
                        let _ = self.confirm();
                    }
                }
                TradingAction::MoveSelection(delta) => {
                    self.move_selection(delta);
                }
                TradingAction::ScrollRows(delta_y) => {
                    let steps = (delta_y.abs() / ROW_HEIGHT).round().max(1.0) as usize;
                    let max_offset = self.filtered.len().saturating_sub(VISIBLE_ROWS);
                    let next = if delta_y > 0.0 {
                        self.scroll_offset.saturating_add(steps).min(max_offset)
                    } else if delta_y < 0.0 {
                        self.scroll_offset.saturating_sub(steps)
                    } else {
                        self.scroll_offset
                    };
                    if next != self.scroll_offset {
                        self.scroll_offset = next;
                        self.dirty = true;
                    }
                }
                TradingAction::ScrollScopes(delta_y) => {
                    let max_offset = self.offered_scopes.len().saturating_sub(1);
                    let next = if delta_y > 0.0 {
                        self.scope_scroll_offset.saturating_add(1).min(max_offset)
                    } else if delta_y < 0.0 {
                        self.scope_scroll_offset.saturating_sub(1)
                    } else {
                        self.scope_scroll_offset
                    };
                    if next != self.scope_scroll_offset {
                        self.scope_scroll_offset = next;
                        self.dirty = true;
                    }
                }
                TradingAction::Confirm => {
                    let _ = self.confirm();
                }
                TradingAction::Cancel => {
                    self.cancel();
                }
            }
        }
        true
    }

    pub fn unmount(&mut self, window: &mut Window) {
        if let Some(handle) = self.mounted_modal.take() {
            let _ = window.close_overlay_immediately(handle.id());
        }
        self.left_pane = None;
        self.search_input = None;
        self.list_host = None;
    }

    pub fn unmount_animated(&mut self, window: &mut Window, _theme: &Theme) {
        if let Some(handle) = self.mounted_modal.take() {
            let _ = handle.dismiss(window);
        }
        self.left_pane = None;
        self.search_input = None;
        self.list_host = None;
    }

    pub fn rebuild(&mut self, window: &mut Window, theme: &Arc<Theme>, tr: &Translate) {
        self.translate = tr.clone();
        if self.closed {
            self.unmount(window);
            self.dirty = false;
            return;
        }

        let viewport = window.viewport();
        let can_patch_in_place = self
            .mounted_modal
            .as_ref()
            .is_some_and(|handle| window.is_alive(handle.panel()))
            && self.left_pane.is_some_and(|node| window.is_alive(node))
            && self.list_host.is_some_and(|node| window.is_alive(node))
            && self
                .mounted_modal
                .as_ref()
                .and_then(ModalHandle::footer)
                .is_some_and(|node| window.is_alive(node))
            && self.last_theme_config == Some(theme.config)
            && self.last_locale == Some(tr.locale())
            && self.last_viewport == viewport;

        if can_patch_in_place {
            if let Some(search) = &mut self.search_input
                && search.value(window) != self.query.as_str()
            {
                search.set_value(window, self.query.as_str(), false);
            }
            if let Some(left_pane) = self.left_pane {
                for child in window.children(left_pane) {
                    window.remove_node(child);
                }
                let mut ctx = UiContext::new(window, Arc::clone(theme));
                self.mount_left_pane_contents(&mut ctx, left_pane, tr);
            }
            if let Some(list_host) = self.list_host {
                for child in window.children(list_host) {
                    window.remove_node(child);
                }
                let mut ctx = UiContext::new(window, Arc::clone(theme));
                self.mount_list_contents(&mut ctx, list_host, tr);
            }
            if let Some(footer) = self.mounted_modal.as_ref().and_then(ModalHandle::footer) {
                for child in window.children(footer) {
                    window.remove_node(child);
                }
                let mut ctx = UiContext::new(window, Arc::clone(theme));
                self.mount_footer(&mut ctx, footer, tr);
            }
            self.dirty = false;
            return;
        }

        let was_search_focused = self
            .search_input
            .as_ref()
            .is_some_and(|s| window.focused_node() == Some(s.text_node()));
        let should_focus_search = !self.has_mounted_once || was_search_focused;
        self.unmount(window);

        let modal_w = if viewport.width.value() > 0.0 {
            (viewport.width.value() - 24.0).clamp(MODAL_WIDTH, 960.0)
        } else {
            MODAL_WIDTH
        };
        let modal_h = if viewport.height.value() > 0.0 {
            (viewport.height.value() - 24.0).clamp(300.0, MODAL_HEIGHT)
        } else {
            MODAL_HEIGHT
        };

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let dismiss_q = Rc::clone(&self.actions);
        let modal_handle = ModalShell::new(tr.text("shell.selector.trading_title"))
            .preset(ModalPreset::SplitPicker)
            .width(px(modal_w))
            .max_height(px(modal_h))
            .show_footer(true)
            .animate_enter(!self.has_mounted_once)
            .mount(
                &mut ctx,
                Some(Box::new(move |_, _| {
                    dismiss_q.borrow_mut().push(TradingAction::Cancel);
                })),
            );
        let modal = modal_handle.panel();
        let body = modal_handle.body();
        let footer = modal_handle
            .footer()
            .expect("trading selector modal has footer");

        let _ = ctx.window.set_layout_style(
            modal,
            LayoutStyle::default()
                .column()
                .size(px(modal_w), px(modal_h))
                .overflow_hidden(),
        );
        let _ = ctx.window.set_layout_style(
            body,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );
        let _ = ctx.window.set_layout_style(
            footer,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ctx.theme.chrome.modal_footer)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(ctx.theme.spacing.lg, px(0.0)))
                .align_center()
                .justify_between()
                .gap(ctx.theme.spacing.md, px(0.0)),
        );

        let key_actions = Rc::clone(&self.actions);
        ctx.window
            .on_event(modal, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::KeyDown { key, .. } = ev.event {
                    match key {
                        KeyCode::ArrowDown => {
                            key_actions
                                .borrow_mut()
                                .push(TradingAction::MoveSelection(1));
                            return Propagation::Stop;
                        }
                        KeyCode::ArrowUp => {
                            key_actions
                                .borrow_mut()
                                .push(TradingAction::MoveSelection(-1));
                            return Propagation::Stop;
                        }
                        KeyCode::PageDown => {
                            key_actions
                                .borrow_mut()
                                .push(TradingAction::MoveSelection(VISIBLE_ROWS as isize));
                            return Propagation::Stop;
                        }
                        KeyCode::PageUp => {
                            key_actions
                                .borrow_mut()
                                .push(TradingAction::MoveSelection(-(VISIBLE_ROWS as isize)));
                            return Propagation::Stop;
                        }
                        KeyCode::Enter => {
                            key_actions.borrow_mut().push(TradingAction::Confirm);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });

        let left_pane = self.mount_left_pane(&mut ctx, body, tr);
        Separator::vertical().mount(&mut ctx, body);
        let (search_handle, list_host) =
            self.mount_right_pane(&mut ctx, body, should_focus_search, tr);
        self.mount_footer(&mut ctx, footer, tr);

        let search_node = search_handle.text_node();
        self.mounted_modal = Some(modal_handle);
        self.left_pane = Some(left_pane);
        self.search_input = Some(search_handle);
        self.list_host = Some(list_host);
        self.last_theme_config = Some(theme.config);
        self.last_locale = Some(tr.locale());
        self.last_viewport = viewport;
        self.has_mounted_once = true;
        self.dirty = false;

        if should_focus_search {
            let _ = ctx.window.focus_node(search_node, false);
        }
    }

    fn mount_left_pane(&self, ctx: &mut UiContext<'_>, parent: NodeId, tr: &Translate) -> NodeId {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let left_pane = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width(px(LEFT_PANE_WIDTH))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs)
                .overflow_hidden(),
            VisualStyle::default().with_background(palette.section_card),
        );
        let scope_scroll_actions = Rc::clone(&self.actions);
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let q = Rc::clone(&scope_scroll_actions);
            ctx.window.on_event(left_pane, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y != 0.0
                {
                    q.borrow_mut().push(TradingAction::ScrollScopes(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }
        self.mount_left_pane_contents(ctx, left_pane, tr);
        left_pane
    }

    fn mount_left_pane_contents(&self, ctx: &mut UiContext<'_>, left_pane: NodeId, tr: &Translate) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        ctx.mount_text(
            left_pane,
            tr.text("shell.selector.scopes"),
            TextRole::Meta,
            palette.text_muted,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(sp.sm, sp.xxs))
                .flex_shrink(0.0),
        );

        if self.offered_scopes.is_empty() {
            ctx.mount_text(
                left_pane,
                tr.text("shell.selector.unloaded_market"),
                TextRole::Meta,
                palette.text_muted,
                LayoutStyle::default().padding(LogicalEdges::xy(sp.sm, sp.sm)),
            );
            return;
        }

        let mut last_venue: Option<VenueId> = None;
        for scope in self.offered_scopes.iter().skip(self.scope_scroll_offset) {
            if last_venue != Some(scope.route.venue) {
                last_venue = Some(scope.route.venue);
                ctx.mount_text(
                    left_pane,
                    venue_display_name(scope.route.venue, tr),
                    TextRole::ControlLabel,
                    palette.text_secondary,
                    LayoutStyle::default()
                        .padding(LogicalEdges::new(sp.sm, sp.sm, sp.sm, sp.xxs))
                        .flex_shrink(0.0),
                );
            }

            let is_active = self.active_scope.as_ref() == Some(&scope.route);
            let row_vis = if is_active {
                VisualStyle::default()
                    .with_background(palette.accent_soft)
                    .with_radius(ctx.theme.radius.base)
                    .with_border(px(1.0), palette.accent_border)
            } else {
                VisualStyle::default().with_radius(ctx.theme.radius.base)
            };

            let row = ctx.mount_box(
                left_pane,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(ROW_HEIGHT))
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::new(sp.lg, px(0.0), sp.sm, px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(sp.xs, px(0.0))
                    .overflow_hidden(),
                row_vis,
            );
            ctx.set_cursor(row, Cursor::Pointer);
            ctx.set_focusable(row, FocusPolicy::TabStop);

            let route_for_click = scope.route.clone();
            let q = Rc::clone(&self.actions);
            wire_click_handler(ctx, row, false, move || {
                q.borrow_mut()
                    .push(TradingAction::SelectScope(route_for_click.clone()));
            });

            let mut label_style = ctx.theme.text_style(
                TextRole::Body,
                if is_active {
                    palette.accent
                } else {
                    palette.text_primary
                },
            );
            label_style.wrap = TextWrap::NoWrap;
            label_style.overflow = TextOverflow::Ellipsis;
            label_style.max_lines = Some(1);
            ctx.mount_text_styled(
                row,
                scope_display_label(&scope.route, tr),
                label_style,
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            );

            let count = self.count_tradable_in_route(&scope.route);
            ctx.mount_text(
                row,
                format_smolstr!("{count}"),
                TextRole::NumericCompact,
                palette.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }
    }

    fn mount_right_pane(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        search_focused: bool,
        tr: &Translate,
    ) -> (SearchInputHandle, NodeId) {
        let sp = ctx.theme.spacing;
        let right_pane = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::all(sp.md))
                .gap(px(0.0), sp.sm)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let placeholder = tr
            .try_text("shell.selector.filter_placeholder")
            .unwrap_or_else(|| SmolStr::new_static("Filter symbols..."));
        let change_q = Rc::clone(&self.actions);
        let submit_q = Rc::clone(&self.actions);
        let search_handle = SearchInput::new(self.query.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .focused(search_focused)
            .a11y_label(placeholder)
            .mount_with(
                ctx,
                right_pane,
                move |next| {
                    change_q
                        .borrow_mut()
                        .push(TradingAction::QueryChanged(next));
                },
                move |_| {
                    submit_q.borrow_mut().push(TradingAction::Confirm);
                },
            );

        let list_host = ctx.mount_box(
            right_pane,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(0.0), px(1.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let scroll_q = Rc::clone(&self.actions);
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let q = Rc::clone(&scroll_q);
            ctx.window.on_event(list_host, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y != 0.0
                {
                    q.borrow_mut().push(TradingAction::ScrollRows(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }
        self.mount_list_contents(ctx, list_host, tr);
        (search_handle, list_host)
    }

    fn mount_list_contents(&self, ctx: &mut UiContext<'_>, list_host: NodeId, tr: &Translate) {
        if self.offered_scopes.is_empty() {
            EmptyState::new(tr.text("shell.selector.unloaded_market"))
                .icon(Some(IconName::Info))
                .mount(ctx, list_host);
        } else if self.filtered.is_empty() {
            EmptyState::new(tr.text("shell.selector.no_instruments"))
                .icon(Some(IconName::Search))
                .mount(ctx, list_host);
        } else {
            let start = self
                .scroll_offset
                .min(self.filtered.len().saturating_sub(1));
            let end = (start + VISIBLE_ROWS).min(self.filtered.len());
            for (offset, listing) in self.filtered[start..end].iter().enumerate() {
                let idx = start + offset;
                let is_selected = self.selected_index == Some(idx);
                self.mount_listing_row(ctx, list_host, idx, listing, is_selected);
            }
        }
    }

    fn mount_listing_row(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        index: usize,
        listing: &ListingInfo,
        is_selected: bool,
    ) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let row_visual = if is_selected {
            VisualStyle::default()
                .with_background(palette.accent_soft)
                .with_radius(ctx.theme.radius.base)
                .with_border(px(1.0), palette.accent_border)
        } else {
            ctx.theme.surface_visual(SurfaceRole::FlatRow)
        };

        let row = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(ROW_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .justify_between()
                .gap(sp.sm, px(0.0))
                .overflow_hidden(),
            row_visual,
        );
        ctx.set_cursor(row, Cursor::Pointer);
        ctx.set_focusable(row, FocusPolicy::PointerOnly);

        let click_q = Rc::clone(&self.actions);
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let q = Rc::clone(&click_q);
            ctx.window.on_event(row, phase, move |ev, _| {
                if let RoutedEvent::Click {
                    button: PointerButton::Primary,
                    click_count,
                    ..
                } = ev.event
                {
                    if click_count >= 2 {
                        q.borrow_mut().push(TradingAction::ConfirmIndex(index));
                    } else {
                        q.borrow_mut().push(TradingAction::SelectIndex(index));
                    }
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }

        let left = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(sp.sm, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mut name_style = ctx.theme.text_style(
            TextRole::ControlLabel,
            if is_selected {
                palette.accent
            } else {
                palette.text_primary
            },
        );
        name_style.wrap = TextWrap::NoWrap;
        name_style.overflow = TextOverflow::Ellipsis;
        name_style.max_lines = Some(1);
        ctx.mount_text_styled(
            left,
            listing.display_name.clone(),
            name_style,
            LayoutStyle::default().flex_shrink(0.0),
        );

        if listing.native_symbol != listing.display_name {
            let mut native_style = ctx.theme.text_style(TextRole::Meta, palette.text_muted);
            native_style.wrap = TextWrap::NoWrap;
            native_style.overflow = TextOverflow::Ellipsis;
            native_style.max_lines = Some(1);
            ctx.mount_text_styled(
                left,
                listing.native_symbol.clone(),
                native_style,
                LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
            );
        }

        let right = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );

        if !listing.base.is_empty() && !listing.quote.is_empty() {
            ctx.mount_text(
                right,
                format_smolstr!("{}/{}", listing.base, listing.quote),
                TextRole::Meta,
                palette.text_secondary,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }

        let kind_label = match listing.kind {
            InstrumentKind::Spot => SmolStr::new_static("SPOT"),
            InstrumentKind::Perpetual => SmolStr::new_static("PERP"),
            InstrumentKind::Outcome => SmolStr::new_static("OUTCOME"),
        };
        Badge::new(kind_label)
            .tone(if is_selected {
                BadgeTone::Accent
            } else {
                BadgeTone::Neutral
            })
            .mount(ctx, right);
    }

    fn mount_footer(&self, ctx: &mut UiContext<'_>, footer: NodeId, tr: &Translate) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let summary = self.selection_summary();

        let mut summary_style = ctx.theme.text_style(TextRole::Meta, palette.text_secondary);
        summary_style.wrap = TextWrap::NoWrap;
        summary_style.overflow = TextOverflow::Ellipsis;
        summary_style.max_lines = Some(1);
        ctx.mount_text_styled(
            footer,
            summary,
            summary_style,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );

        let buttons = ctx.mount_box(
            footer,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );

        let cancel_q = Rc::clone(&self.actions);
        Button::new(tr.text("common.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, buttons, move || {
                cancel_q.borrow_mut().push(TradingAction::Cancel);
            });

        let ok_q = Rc::clone(&self.actions);
        Button::new(tr.text("common.confirm"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .disabled(self.selected_listing().is_none())
            .mount_with(ctx, buttons, move || {
                ok_q.borrow_mut().push(TradingAction::Confirm);
            });
    }

    fn count_tradable_in_route(&self, route: &VenueRoute) -> usize {
        self.catalog
            .listings_for_route(route)
            .filter(|listing| {
                listing.status == ListingStatus::Trading
                    && listing
                        .capabilities
                        .contains(self.request.capability.required_capability)
                    && self.request.capability.kind_filter.matches(listing.kind)
            })
            .count()
    }

    fn recompute_filtered(&mut self, prefer_current: bool) {
        let Some(route) = self.active_scope.clone() else {
            self.filtered.clear();
            self.selected_index = None;
            self.scroll_offset = 0;
            return;
        };

        let trimmed = self.query.trim();
        let pattern = (!trimmed.is_empty())
            .then(|| Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart));

        let mut utf32_buf: Vec<char> = Vec::with_capacity(64);
        let mut scored: Vec<(u32, ListingInfo)> = Vec::new();
        for listing in self.catalog.listings_for_route(&route) {
            if listing.status != ListingStatus::Trading {
                continue;
            }
            if !listing
                .capabilities
                .contains(self.request.capability.required_capability)
            {
                continue;
            }
            if !self.request.capability.kind_filter.matches(listing.kind) {
                continue;
            }

            if let Some(pat) = &pattern {
                let mut best: Option<u32> = None;
                for field in [
                    listing.display_name.as_str(),
                    listing.native_symbol.as_str(),
                    listing.base.as_str(),
                    listing.quote.as_str(),
                ] {
                    if field.is_empty() {
                        continue;
                    }
                    let hay = Utf32Str::new(field, &mut utf32_buf);
                    if let Some(score) = pat.score(hay, &mut self.matcher) {
                        best = Some(best.map_or(score, |prev| prev.max(score)));
                    }
                }
                if let Some(score) = best {
                    scored.push((score, listing.clone()));
                }
            } else {
                scored.push((0, listing.clone()));
            }
        }

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.display_name.cmp(&b.1.display_name))
                .then_with(|| a.1.key.symbol.cmp(&b.1.key.symbol))
                .then_with(|| a.1.key.route.cmp(&b.1.key.route))
        });

        self.filtered = scored.into_iter().map(|(_, info)| info).collect();
        if self.filtered.is_empty() {
            self.selected_index = None;
            self.scroll_offset = 0;
            return;
        }

        if prefer_current
            && let Some(current) = &self.request.current
            && let Some(pos) = self
                .filtered
                .iter()
                .position(|item| item.key == current.listing)
        {
            self.selected_index = Some(pos);
            self.ensure_selected_visible();
            return;
        }

        self.selected_index = Some(0);
        self.scroll_offset = 0;
    }

    fn ensure_selected_visible(&mut self) {
        let Some(idx) = self.selected_index else {
            self.scroll_offset = 0;
            return;
        };
        if idx < self.scroll_offset {
            self.scroll_offset = idx;
        } else if idx >= self.scroll_offset + VISIBLE_ROWS {
            self.scroll_offset = idx + 1 - VISIBLE_ROWS;
        }
        let max_offset = self.filtered.len().saturating_sub(VISIBLE_ROWS);
        self.scroll_offset = self.scroll_offset.min(max_offset);
    }
}

fn compute_offered_scopes(
    catalog: &CatalogSnapshot,
    capability: InstrumentCapabilitySpec,
) -> Vec<ScopeDescriptor> {
    let mut scopes: Vec<ScopeDescriptor> = catalog
        .scopes()
        .iter()
        .filter(|scope| {
            scope.has_catalog
                && capability.accepts_venue(scope.route.venue)
                && scope.capabilities.contains(capability.required_capability)
        })
        .cloned()
        .collect();
    scopes.sort_by(|a, b| {
        a.route
            .venue
            .cmp(&b.route.venue)
            .then_with(|| a.route.scope.cmp(&b.route.scope))
    });
    scopes
}

fn scope_display_label(route: &VenueRoute, tr: &Translate) -> SmolStr {
    match route.scope.as_str() {
        "spot" | "core-spot" => tr.text("instrument_selector.spot"),
        "usd-m-perp" => tr.text("settings_ui.market_participants.binance_usd_m_perp"),
        "swap" => SmolStr::new_static("SWAP"),
        "core-perp" => SmolStr::new_static("PERP"),
        "us" => SmolStr::new_static("US"),
        other => SmolStr::from_iter(other.chars().flat_map(char::to_uppercase)),
    }
}
