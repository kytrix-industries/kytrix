use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::Translate;
use market_model::{
    CatalogSnapshot, InstrumentKind, InstrumentSelection, ListingInfo, ListingStatus,
    ScopeDescriptor, VenueId, VenueRoute,
};
use nucleo::{
    Config as MatcherConfig, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::Window,
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    tree::{FocusPolicy, NodeId},
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{Badge, BadgeTone},
        input::TextInput,
    },
    kit::{
        context::UiContext,
        icon::IconName,
        interactive::{OverlayDirection, OverlayTransition, wire_click_handler},
        surface::{EmptyState, GlassOverlay, Separator},
    },
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
};
use widget::{
    descriptor::InstrumentCapabilitySpec,
    services::{InstrumentPickedCallback, InstrumentPickerRequest},
};

use crate::app::services::venue_display_name;

const MODAL_WIDTH: f32 = 720.0;
const MODAL_HEIGHT: f32 = 520.0;
const LEFT_PANE_WIDTH: f32 = 188.0;
const FOOTER_HEIGHT: f32 = 40.0;
const ROW_HEIGHT: f32 = 26.0;
const VISIBLE_ROWS: usize = 14;
const SCRIM_Z_INDEX: i32 = 229;
const MODAL_Z_INDEX: i32 = 230;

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
    mounted_scrim: Option<NodeId>,
    mounted_modal: Option<NodeId>,
    search_text_node: Option<NodeId>,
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
            mounted_scrim: None,
            mounted_modal: None,
            search_text_node: None,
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
        self.mounted_scrim
    }

    pub fn mounted_modal(&self) -> Option<NodeId> {
        self.mounted_modal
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
        if let Some(scrim) = self.mounted_scrim.take()
            && window.tree.is_alive(scrim)
        {
            window.remove_node(scrim);
        }
        self.mounted_modal = None;
        self.search_text_node = None;
    }

    pub fn unmount_animated(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(scrim) = self.mounted_scrim.take()
            && window.tree.is_alive(scrim)
        {
            OverlayTransition::animate_scrim_exit_and_remove(
                window,
                scrim,
                self.mounted_modal.take(),
                theme,
                OverlayDirection::Center,
            );
        } else {
            self.mounted_modal = None;
        }
        self.search_text_node = None;
    }

    pub fn rebuild(&mut self, window: &mut Window, theme: &Arc<Theme>, tr: &Translate) {
        self.translate = tr.clone();
        let should_focus_search = if !self.has_mounted_once {
            true
        } else {
            self.search_text_node
                .is_some_and(|node| window.interaction.focus.focused() == Some(node))
        };

        self.unmount(window);
        if self.closed {
            self.dirty = false;
            return;
        }

        let viewport = window.viewport;
        let modal_w = if viewport.width.value() > 0.0 {
            (viewport.width.value() - 24.0).clamp(360.0, MODAL_WIDTH)
        } else {
            MODAL_WIDTH
        };
        let modal_h = if viewport.height.value() > 0.0 {
            (viewport.height.value() - 24.0).clamp(300.0, MODAL_HEIGHT)
        } else {
            MODAL_HEIGHT
        };

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let root = ctx.root();
        let palette = ctx.theme.palette;

        let scrim = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
            VisualStyle::default().with_background(palette.scrim),
        );
        ctx.set_z_index(scrim, SCRIM_Z_INDEX);

        let scrim_actions = Rc::clone(&self.actions);
        ctx.window
            .interaction
            .on_event(scrim, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::Click {
                    button: PointerButton::Primary,
                    ..
                } = ev.event
                {
                    scrim_actions.borrow_mut().push(TradingAction::Cancel);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let modal = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .size(px(modal_w), px(modal_h))
                    .overflow_hidden(),
            )
            .z_index(MODAL_Z_INDEX)
            .mount(&mut ctx, scrim);
        if let Ok(rare) = ctx.window.tree.rare_mut(modal) {
            rare.is_popup_root = true;
            rare.a11y_label = Some(tr.text("shell.selector.trading_title"));
        }

        let key_actions = Rc::clone(&self.actions);
        ctx.window
            .interaction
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
                        KeyCode::Escape => {
                            key_actions.borrow_mut().push(TradingAction::Cancel);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });

        let header = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(40.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(14.0), px(0.0)))
                .align_center()
                .justify_between(),
            VisualStyle::default(),
        );
        ctx.mount_text(
            header,
            tr.text("shell.selector.trading_title"),
            TextRole::Heading,
            palette.text_primary,
            LayoutStyle::default(),
        );
        let close_actions = Rc::clone(&self.actions);
        IconButton::new(IconName::Close, tr.text("common.close"))
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, header, move || {
                close_actions.borrow_mut().push(TradingAction::Cancel);
            });
        Separator::horizontal().mount(&mut ctx, modal);

        let body = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        self.mount_left_pane(&mut ctx, body, tr);
        Separator::vertical().mount(&mut ctx, body);
        let search_node = self.mount_right_pane(&mut ctx, body, should_focus_search, tr);

        Separator::horizontal().mount(&mut ctx, modal);
        self.mount_footer(&mut ctx, modal, tr);

        self.mounted_scrim = Some(scrim);
        self.mounted_modal = Some(modal);
        self.search_text_node = Some(search_node);
        if !self.has_mounted_once {
            OverlayTransition::animate_scrim_enter(&mut ctx, scrim);
            OverlayTransition::animate_enter(&mut ctx, modal, OverlayDirection::Center);
        }
        self.has_mounted_once = true;
        self.dirty = false;

        if should_focus_search {
            ctx.window
                .interaction
                .focus
                .focus(&ctx.window.tree, search_node, false);
        }
    }

    fn mount_left_pane(&self, ctx: &mut UiContext<'_>, parent: NodeId, tr: &Translate) {
        let palette = ctx.theme.palette;
        let left_pane = ctx.mount_surface(
            parent,
            SurfaceRole::Content,
            LayoutStyle::default()
                .column()
                .width(px(LEFT_PANE_WIDTH))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(4.0))
                .overflow_hidden(),
        );
        let scope_scroll_actions = Rc::clone(&self.actions);
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let q = Rc::clone(&scope_scroll_actions);
            ctx.window
                .interaction
                .on_event(left_pane, phase, move |ev, _| {
                    if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                        q.borrow_mut().push(TradingAction::ScrollScopes(delta_y));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });
        }

        ctx.mount_text(
            left_pane,
            tr.text("shell.selector.scopes"),
            TextRole::Micro,
            palette.text_muted,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(px(6.0), px(2.0)))
                .flex_shrink(0.0),
        );

        if self.offered_scopes.is_empty() {
            ctx.mount_text(
                left_pane,
                tr.text("shell.selector.unloaded_market"),
                TextRole::Meta,
                palette.text_muted,
                LayoutStyle::default().padding(LogicalEdges::xy(px(6.0), px(8.0))),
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
                    TextRole::Label,
                    palette.text_secondary,
                    LayoutStyle::default()
                        .padding(LogicalEdges::new(px(6.0), px(6.0), px(6.0), px(2.0)))
                        .flex_shrink(0.0),
                );
            }

            let is_active = self.active_scope.as_ref() == Some(&scope.route);
            let row_vis = if is_active {
                VisualStyle::default()
                    .with_background(palette.accent_soft)
                    .with_radius(ctx.theme.radius.control)
                    .with_border(px(1.0), palette.accent_border)
            } else {
                VisualStyle::default().with_radius(ctx.theme.radius.control)
            };

            let row = ctx.mount_box(
                left_pane,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(26.0))
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::new(px(14.0), px(0.0), px(6.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(px(4.0), px(0.0))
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
                TextRole::Micro,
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
    ) -> NodeId {
        let right_pane = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let placeholder = tr
            .try_text("shell.selector.filter_placeholder")
            .unwrap_or_else(|| SmolStr::new_static("Filter symbols..."));
        let change_q = Rc::clone(&self.actions);
        let submit_q = Rc::clone(&self.actions);
        let (_, search_text_node) = TextInput::new(self.query.clone())
            .placeholder(placeholder.clone())
            .leading_icon(IconName::Search)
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
            ctx.window
                .interaction
                .on_event(list_host, phase, move |ev, _| {
                    if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                        q.borrow_mut().push(TradingAction::ScrollRows(delta_y));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });
        }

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

        search_text_node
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
        let row_visual = if is_selected {
            VisualStyle::default()
                .with_background(palette.accent_soft)
                .with_radius(ctx.theme.radius.control)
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
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            row_visual,
        );
        ctx.set_cursor(row, Cursor::Pointer);
        ctx.set_focusable(row, FocusPolicy::PointerOnly);

        let click_q = Rc::clone(&self.actions);
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let q = Rc::clone(&click_q);
            ctx.window.interaction.on_event(row, phase, move |ev, _| {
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
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mut name_style = ctx.theme.text_style(
            TextRole::Label,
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
            let mut native_style = ctx.theme.text_style(TextRole::Micro, palette.text_muted);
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
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );

        if !listing.base.is_empty() && !listing.quote.is_empty() {
            ctx.mount_text(
                right,
                format_smolstr!("{}/{}", listing.base, listing.quote),
                TextRole::Micro,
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

    fn mount_footer(&self, ctx: &mut UiContext<'_>, parent: NodeId, tr: &Translate) {
        let palette = ctx.theme.palette;
        let footer = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(FOOTER_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(14.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );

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
                .gap(px(8.0), px(0.0)),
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
