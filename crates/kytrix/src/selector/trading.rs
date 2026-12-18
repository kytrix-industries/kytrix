use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use config::schema::NetworkSettings;
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    error::VenueLoadState,
    instrument::{
        CatalogSnapshot, InstrumentKind, InstrumentSelection, ListingInfo, ListingStatus,
    },
    ports::VenueDirectory,
    venue::{ScopeDescriptor, VenueId, VenueRoute, venue_descriptor},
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
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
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
    descriptor::{InstrumentCapabilitySpec, InstrumentKindFilter},
    services::{InstrumentPickedCallback, InstrumentPickerRequest},
};

use crate::{
    app::services::venue_display_name,
    selector::venue_connect::{
        SelectorShellRequest, mount_left_venue_row, mount_venue_connect_panel,
        mount_venue_header_row,
    },
};

const MODAL_WIDTH: f32 = 760.0;
const MODAL_HEIGHT: f32 = 520.0;
const LEFT_PANE_WIDTH: f32 = 188.0;
const ROW_HEIGHT: f32 = 26.0;
const VISIBLE_ROWS: usize = 14;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ActiveTarget {
    Scope(VenueRoute),
    UnloadedVenue(VenueId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum LeftItem {
    VenueHeader(VenueId),
    Scope(ScopeDescriptor),
    UnloadedVenue(VenueId),
}

#[derive(Clone, Debug)]
enum TradingAction {
    SelectScope(VenueRoute),
    SelectUnloadedVenue(VenueId),
    QueryChanged(SmolStr),
    SelectIndex(usize),
    ConfirmIndex(usize),
    MoveSelection(isize),
    ScrollRows(f32),
    ScrollScopes(f32),
    SetScopeScrollOffset(usize),
    SetRowScrollOffset(usize),
    ShellRequest(SelectorShellRequest),
    Confirm,
    Cancel,
}

#[derive(Clone, Default)]
struct ScopeSyncState {
    items: Vec<LeftItem>,
    offset: usize,
    slot_h: f32,
    gap_px: f32,
}

#[derive(Clone, Eq, PartialEq)]
struct LeftPaneSignature {
    items: Vec<LeftItem>,
    active_target: Option<ActiveTarget>,
    scope_scroll_offset: usize,
    catalog_gen: u64,
    venue_states: Vec<(VenueId, VenueLoadState, bool)>,
}

type TradingActionQueue = Rc<RefCell<Vec<TradingAction>>>;

pub struct TradingSelector {
    request: InstrumentPickerRequest,
    catalog: Arc<CatalogSnapshot>,
    venue_directory: Arc<dyn VenueDirectory>,
    network: NetworkSettings,
    translate: Translate,
    left_items: Vec<LeftItem>,
    offered_scopes: Vec<ScopeDescriptor>,
    active_target: Option<ActiveTarget>,
    query: SmolStr,
    matcher: Matcher,
    filtered: Vec<ListingInfo>,
    selected_index: Option<usize>,
    scroll_offset: usize,
    scope_scroll_offset: usize,
    on_pick: Option<InstrumentPickedCallback>,
    closed: bool,
    dirty: bool,
    pending_focus_search: bool,
    mounted_modal: Option<ModalHandle>,
    left_pane: Option<NodeId>,
    scope_vp: Option<NodeId>,
    scope_rows_slot: Option<NodeId>,
    scope_scrollbar: Option<OverlayScrollbarHandle>,
    scope_sync_state: Rc<RefCell<ScopeSyncState>>,
    search_slot: Option<NodeId>,
    search_input: Option<SearchInputHandle>,
    list_host: Option<NodeId>,
    list_rows_slot: Option<NodeId>,
    list_scrollbar: Option<OverlayScrollbarHandle>,
    list_sync_state: Rc<Cell<(usize, usize, f32)>>,
    connect_host: Option<NodeId>,
    last_theme: Option<Theme>,
    last_theme_config: Option<ThemeConfig>,
    last_locale: Option<Locale>,
    last_viewport: LogicalSize,
    last_left_sig: Option<LeftPaneSignature>,
    last_venue_snapshot: [(VenueLoadState, bool); VenueId::ALL.len()],
    has_mounted_once: bool,
    actions: TradingActionQueue,
    shell_requests: Vec<SelectorShellRequest>,
}

impl TradingSelector {
    pub fn new(
        request: InstrumentPickerRequest,
        catalog: Arc<CatalogSnapshot>,
        venue_directory: Arc<dyn VenueDirectory>,
        network: NetworkSettings,
        tr: Translate,
        on_pick: InstrumentPickedCallback,
    ) -> Self {
        let last_venue_snapshot = snapshot_venue_states(venue_directory.as_ref());
        Self::new_with_states(
            request,
            catalog,
            venue_directory,
            last_venue_snapshot,
            network,
            tr,
            on_pick,
        )
    }

    pub fn new_with_states(
        request: InstrumentPickerRequest,
        catalog: Arc<CatalogSnapshot>,
        venue_directory: Arc<dyn VenueDirectory>,
        venue_states: [(VenueLoadState, bool); VenueId::ALL.len()],
        network: NetworkSettings,
        tr: Translate,
        on_pick: InstrumentPickedCallback,
    ) -> Self {
        let (left_items, offered_scopes) =
            compute_left_items(&catalog, &venue_states, request.capability);
        let active_target = resolve_initial_target(&request, &offered_scopes, &left_items);

        let mut selector = Self {
            request,
            catalog,
            venue_directory,
            network,
            translate: tr,
            left_items,
            offered_scopes,
            active_target,
            query: SmolStr::new_static(""),
            matcher: Matcher::new(MatcherConfig::DEFAULT),
            filtered: Vec::new(),
            selected_index: None,
            scroll_offset: 0,
            scope_scroll_offset: 0,
            on_pick: Some(on_pick),
            closed: false,
            dirty: true,
            pending_focus_search: false,
            mounted_modal: None,
            left_pane: None,
            scope_vp: None,
            scope_rows_slot: None,
            scope_scrollbar: None,
            scope_sync_state: Rc::new(RefCell::new(ScopeSyncState::default())),
            search_slot: None,
            search_input: None,
            list_host: None,
            list_rows_slot: None,
            list_scrollbar: None,
            list_sync_state: Rc::new(Cell::new((0, 0, 0.0))),
            connect_host: None,
            last_theme: None,
            last_theme_config: None,
            last_locale: None,
            last_viewport: LogicalSize::ZERO,
            last_left_sig: None,
            last_venue_snapshot: venue_states,
            has_mounted_once: false,
            actions: Rc::new(RefCell::new(Vec::with_capacity(8))),
            shell_requests: Vec::new(),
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
        if matches!(&self.active_target, Some(ActiveTarget::Scope(cur)) if cur == &route) {
            return;
        }
        if !self.offered_scopes.iter().any(|scope| scope.route == route) {
            return;
        }
        self.active_target = Some(ActiveTarget::Scope(route));
        self.scroll_offset = 0;
        let preserve_current = self.query.trim().is_empty();
        self.recompute_filtered(preserve_current);
        self.dirty = true;
    }

    pub fn select_unloaded_venue(&mut self, venue: VenueId) {
        if self.active_target.as_ref() == Some(&ActiveTarget::UnloadedVenue(venue)) {
            return;
        }
        if !self
            .left_items
            .iter()
            .any(|item| matches!(item, LeftItem::UnloadedVenue(v) if *v == venue))
        {
            return;
        }
        self.active_target = Some(ActiveTarget::UnloadedVenue(venue));
        self.pending_focus_search = false;
        self.scroll_offset = 0;
        self.filtered.clear();
        self.selected_index = None;
        self.dirty = true;
    }

    pub fn move_selection(&mut self, delta: isize) {
        if !matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
            self.selected_index = None;
            self.scroll_offset = 0;
            return;
        }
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
        if !matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
            return None;
        }
        self.selected_index.and_then(|idx| self.filtered.get(idx))
    }

    pub fn confirm(&mut self) -> Option<InstrumentSelection> {
        if !matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
            return None;
        }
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
            || (self.pending_focus_search
                && matches!(self.active_target, Some(ActiveTarget::Scope(_))))
    }

    pub fn query(&self) -> &SmolStr {
        &self.query
    }

    pub fn active_target(&self) -> Option<&ActiveTarget> {
        self.active_target.as_ref()
    }

    pub fn active_scope(&self) -> Option<&VenueRoute> {
        match &self.active_target {
            Some(ActiveTarget::Scope(route)) => Some(route),
            _ => None,
        }
    }

    pub fn offered_scopes(&self) -> &[ScopeDescriptor] {
        &self.offered_scopes
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected_index
    }

    pub fn selection_summary(&self) -> SmolStr {
        match &self.active_target {
            Some(ActiveTarget::UnloadedVenue(venue)) => {
                let name = venue_display_name(*venue, &self.translate);
                self.translate
                    .format("shell.selector.disconnected_hint", &[("venue", &name)])
            }
            Some(ActiveTarget::Scope(_)) => {
                if let Some(listing) = self.selected_listing() {
                    let venue_name = venue_display_name(listing.key.route.venue, &self.translate);
                    let scope_name = scope_display_label(&listing.key.route, &self.translate);
                    format_smolstr!("{} · {venue_name} / {scope_name}", listing.key.symbol)
                } else {
                    self.translate.text("shell.selector.no_instruments")
                }
            }
            None => self.translate.text("shell.selector.all_disconnected_title"),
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

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn scope_scroll_offset(&self) -> usize {
        self.scope_scroll_offset
    }

    pub fn scope_scrollbar(&self) -> Option<&OverlayScrollbarHandle> {
        self.scope_scrollbar.as_ref()
    }

    pub fn list_scrollbar(&self) -> Option<&OverlayScrollbarHandle> {
        self.list_scrollbar.as_ref()
    }

    pub fn scope_vp(&self) -> Option<NodeId> {
        self.scope_vp
    }

    pub fn list_host(&self) -> Option<NodeId> {
        self.list_host
    }

    pub fn drain_shell_requests(&mut self) -> Vec<SelectorShellRequest> {
        std::mem::take(&mut self.shell_requests)
    }

    pub fn set_network_settings(&mut self, network: NetworkSettings) {
        if self.network != network {
            self.network = network;
            self.dirty = true;
        }
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        if let Some(sb) = &self.scope_scrollbar {
            sb.sync_theme(window, theme);
        }
        if let Some(sb) = &self.list_scrollbar {
            sb.sync_theme(window, theme);
        }
    }

    pub fn update_catalog(&mut self, catalog: Arc<CatalogSnapshot>) {
        let network = self.network.clone();
        self.sync_venue_states(catalog, network);
    }

    pub fn sync_venue_states(&mut self, catalog: Arc<CatalogSnapshot>, network: NetworkSettings) {
        let next_snapshot = snapshot_venue_states(self.venue_directory.as_ref());
        self.sync_venue_states_with_snapshot(catalog, next_snapshot, network);
    }

    pub fn sync_venue_states_with_snapshot(
        &mut self,
        catalog: Arc<CatalogSnapshot>,
        next_snapshot: [(VenueLoadState, bool); VenueId::ALL.len()],
        network: NetworkSettings,
    ) {
        let catalog_changed = self.catalog.generation() != catalog.generation();
        let states_changed = next_snapshot != self.last_venue_snapshot;
        let network_changed = self.network != network;
        if !catalog_changed && !states_changed && !network_changed {
            return;
        }

        let previous_key = self.selected_listing().map(|l| l.key.clone());
        let previous_target = self.active_target.clone();
        self.catalog = catalog;
        self.network = network;
        self.last_venue_snapshot = next_snapshot;

        let (next_items, next_scopes) = compute_left_items(
            &self.catalog,
            &self.last_venue_snapshot,
            self.request.capability,
        );
        self.left_items = next_items;
        self.offered_scopes = next_scopes;

        self.active_target = match previous_target {
            Some(ActiveTarget::Scope(route)) => {
                if self.offered_scopes.iter().any(|s| s.route == route) {
                    Some(ActiveTarget::Scope(route))
                } else if self
                    .left_items
                    .iter()
                    .any(|it| matches!(it, LeftItem::UnloadedVenue(v) if *v == route.venue))
                {
                    self.pending_focus_search = false;
                    Some(ActiveTarget::UnloadedVenue(route.venue))
                } else {
                    resolve_initial_target(&self.request, &self.offered_scopes, &self.left_items)
                }
            }
            Some(ActiveTarget::UnloadedVenue(venue)) => {
                if matches!(
                    self.last_venue_snapshot[venue as usize].0,
                    VenueLoadState::Loaded
                ) {
                    let preferred = self
                        .request
                        .current
                        .as_ref()
                        .map(|sel| &sel.listing.route)
                        .filter(|r| {
                            r.venue == venue && self.offered_scopes.iter().any(|s| &s.route == *r)
                        })
                        .cloned()
                        .or_else(|| {
                            self.offered_scopes
                                .iter()
                                .find(|s| s.route.venue == venue)
                                .map(|s| s.route.clone())
                        });
                    if let Some(scope_route) = preferred {
                        self.pending_focus_search = true;
                        Some(ActiveTarget::Scope(scope_route))
                    } else if self
                        .left_items
                        .iter()
                        .any(|it| matches!(it, LeftItem::UnloadedVenue(v) if *v == venue))
                    {
                        self.pending_focus_search = false;
                        Some(ActiveTarget::UnloadedVenue(venue))
                    } else {
                        resolve_initial_target(
                            &self.request,
                            &self.offered_scopes,
                            &self.left_items,
                        )
                    }
                } else if self
                    .left_items
                    .iter()
                    .any(|it| matches!(it, LeftItem::UnloadedVenue(v) if *v == venue))
                {
                    self.pending_focus_search = false;
                    Some(ActiveTarget::UnloadedVenue(venue))
                } else {
                    resolve_initial_target(&self.request, &self.offered_scopes, &self.left_items)
                }
            }
            None => {
                let next =
                    resolve_initial_target(&self.request, &self.offered_scopes, &self.left_items);
                if matches!(next, Some(ActiveTarget::Scope(_))) {
                    self.pending_focus_search = true;
                }
                next
            }
        };

        self.recompute_filtered(self.query.trim().is_empty());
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
        let is_scope_active = matches!(self.active_target, Some(ActiveTarget::Scope(_)));
        match code {
            KeyCode::ArrowDown if is_scope_active => {
                self.move_selection(1);
                true
            }
            KeyCode::ArrowUp if is_scope_active => {
                self.move_selection(-1);
                true
            }
            KeyCode::PageDown if is_scope_active => {
                self.move_selection(self.effective_row_cap() as isize);
                true
            }
            KeyCode::PageUp if is_scope_active => {
                self.move_selection(-(self.effective_row_cap() as isize));
                true
            }
            KeyCode::Enter => {
                if is_scope_active {
                    let _ = self.confirm();
                }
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
                TradingAction::SelectUnloadedVenue(venue) => {
                    self.select_unloaded_venue(venue);
                }
                TradingAction::QueryChanged(next) => {
                    self.set_query(next);
                }
                TradingAction::SelectIndex(idx) => {
                    if matches!(self.active_target, Some(ActiveTarget::Scope(_)))
                        && idx < self.filtered.len()
                        && self.selected_index != Some(idx)
                    {
                        self.selected_index = Some(idx);
                        self.ensure_selected_visible();
                        self.dirty = true;
                    }
                }
                TradingAction::ConfirmIndex(idx) => {
                    if matches!(self.active_target, Some(ActiveTarget::Scope(_)))
                        && idx < self.filtered.len()
                    {
                        self.selected_index = Some(idx);
                        let _ = self.confirm();
                    }
                }
                TradingAction::MoveSelection(delta) => {
                    if matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
                        self.move_selection(delta);
                    }
                }
                TradingAction::ScrollRows(delta_y) => {
                    let steps = (delta_y.abs() / ROW_HEIGHT).round().max(1.0) as usize;
                    let cap = self.effective_row_cap();
                    let max_offset = self.filtered.len().saturating_sub(cap);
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
                    let max_offset = self.effective_scope_max_offset();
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
                TradingAction::SetScopeScrollOffset(offset) => {
                    let max_offset = self.effective_scope_max_offset();
                    let next = offset.min(max_offset);
                    if next != self.scope_scroll_offset {
                        self.scope_scroll_offset = next;
                        self.dirty = true;
                    }
                }
                TradingAction::SetRowScrollOffset(offset) => {
                    let cap = self.effective_row_cap();
                    let max_offset = self.filtered.len().saturating_sub(cap);
                    let next = offset.min(max_offset);
                    if next != self.scroll_offset {
                        self.scroll_offset = next;
                        self.dirty = true;
                    }
                }
                TradingAction::ShellRequest(req) => {
                    self.shell_requests.push(req);
                }
                TradingAction::Confirm => {
                    if matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
                        let _ = self.confirm();
                    }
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
        self.scope_vp = None;
        self.scope_rows_slot = None;
        self.scope_scrollbar = None;
        self.search_slot = None;
        self.search_input = None;
        self.list_host = None;
        self.list_rows_slot = None;
        self.list_scrollbar = None;
        self.connect_host = None;
        self.last_theme = None;
        self.last_left_sig = None;
    }

    pub fn unmount_animated(&mut self, window: &mut Window, _theme: &Theme) {
        if let Some(handle) = self.mounted_modal.take() {
            let _ = handle.dismiss(window);
        }
        self.left_pane = None;
        self.scope_vp = None;
        self.scope_rows_slot = None;
        self.scope_scrollbar = None;
        self.search_slot = None;
        self.search_input = None;
        self.list_host = None;
        self.list_rows_slot = None;
        self.list_scrollbar = None;
        self.connect_host = None;
        self.last_theme = None;
        self.last_left_sig = None;
    }

    pub fn rebuild(&mut self, window: &mut Window, theme: &Arc<Theme>, tr: &Translate) {
        self.translate = tr.clone();
        if self.closed {
            self.unmount(window);
            self.dirty = false;
            return;
        }

        let viewport = window.viewport();
        let is_scope_active = matches!(self.active_target, Some(ActiveTarget::Scope(_)));
        let can_patch_in_place = self
            .mounted_modal
            .as_ref()
            .is_some_and(|handle| window.is_alive(handle.panel()))
            && self.left_pane.is_some_and(|node| window.is_alive(node))
            && self.scope_vp.is_some_and(|node| window.is_alive(node))
            && self
                .scope_rows_slot
                .is_some_and(|node| window.is_alive(node))
            && self.search_slot.is_some_and(|node| window.is_alive(node))
            && self.list_host.is_some_and(|node| window.is_alive(node))
            && self
                .list_rows_slot
                .is_some_and(|node| window.is_alive(node))
            && self.connect_host.is_some_and(|node| window.is_alive(node))
            && self
                .mounted_modal
                .as_ref()
                .and_then(ModalHandle::footer)
                .is_some_and(|node| window.is_alive(node))
            && self.last_theme_config == Some(theme.config)
            && self.last_locale == Some(tr.locale())
            && self.last_viewport == viewport;

        if can_patch_in_place {
            if !self.dirty {
                if is_scope_active
                    && self.pending_focus_search
                    && let Some(search) = &self.search_input
                    && window.focus_node(search.text_node(), false)
                {
                    self.pending_focus_search = false;
                }
                return;
            }
            if self.last_theme.as_ref() != Some(theme.as_ref()) {
                self.sync_theme(window, theme);
                self.last_theme = Some(theme.as_ref().clone());
            }

            if let Some(search_slot) = self.search_slot {
                let _ = window.set_layout_style(search_slot, search_slot_layout(is_scope_active));
            }
            if let Some(search) = &mut self.search_input {
                search.set_disabled(window, !is_scope_active, theme);
                if is_scope_active && search.value(window) != self.query.as_str() {
                    search.set_value(window, self.query.as_str(), false);
                }
                if is_scope_active && self.pending_focus_search {
                    if window.focus_node(search.text_node(), false) {
                        self.pending_focus_search = false;
                    }
                } else if !is_scope_active
                    && window.focused_node() == Some(search.text_node())
                    && let Some(modal) = self.mounted_modal()
                {
                    let _ = window.focus_node(modal, false);
                }
            }

            let next_left_sig = self.current_left_signature();
            if self.last_left_sig.as_ref() != Some(&next_left_sig)
                && let Some(scope_rows_slot) = self.scope_rows_slot
            {
                let slot_h = self
                    .scope_vp
                    .map_or(0.0, |vp| window.node_screen_rect(vp).size.height.0);
                {
                    let mut st = self.scope_sync_state.borrow_mut();
                    st.items = self.left_items.clone();
                    st.slot_h = slot_h;
                    st.gap_px = theme.spacing.xs.0;
                }
                let max_scope_off = self.effective_scope_max_offset();
                self.scope_scroll_offset = self.scope_scroll_offset.min(max_scope_off);
                self.scope_sync_state.borrow_mut().offset = self.scope_scroll_offset;
                window.clear_children(scope_rows_slot);
                let mut ctx = UiContext::new(window, Arc::clone(theme));
                self.mount_scope_contents(&mut ctx, scope_rows_slot, tr);
                if let Some(sb) = &self.scope_scrollbar {
                    let st = self.scope_sync_state.borrow();
                    sync_scope_scrollbar(ctx.window, sb, &st);
                }
                self.last_left_sig = Some(next_left_sig);
            }

            if let (Some(list_host), Some(list_rows_slot), Some(connect_host)) =
                (self.list_host, self.list_rows_slot, self.connect_host)
            {
                if is_scope_active {
                    let _ = window.set_layout_style(list_host, list_host_layout(true));
                    let _ = window.set_layout_style(connect_host, connect_host_layout(false));
                    window.clear_children(connect_host);

                    let slot_h = window.node_screen_rect(list_host).size.height.0;
                    self.list_sync_state
                        .set((self.filtered.len(), self.scroll_offset, slot_h));
                    let cap = self.effective_row_cap();
                    self.scroll_offset = self
                        .scroll_offset
                        .min(self.filtered.len().saturating_sub(cap));
                    self.list_sync_state
                        .set((self.filtered.len(), self.scroll_offset, slot_h));
                    window.clear_children(list_rows_slot);
                    let mut ctx = UiContext::new(window, Arc::clone(theme));
                    self.mount_list_contents(&mut ctx, list_rows_slot, tr);
                    if let Some(sb) = &self.list_scrollbar {
                        sync_list_scrollbar(
                            ctx.window,
                            sb,
                            self.filtered.len(),
                            self.scroll_offset,
                            slot_h,
                        );
                    }
                } else {
                    let _ = window.set_layout_style(list_host, list_host_layout(false));
                    let _ = window.set_layout_style(connect_host, connect_host_layout(true));
                    window.clear_children(list_rows_slot);
                    window.clear_children(connect_host);
                    if let Some(sb) = &self.list_scrollbar {
                        sync_list_scrollbar(window, sb, 0, 0, 0.0);
                    }
                    let mut ctx = UiContext::new(window, Arc::clone(theme));
                    self.mount_unloaded_connect(&mut ctx, connect_host, tr);
                }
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
        let should_focus_search = is_scope_active
            && (!self.has_mounted_once || was_search_focused || self.pending_focus_search);
        self.pending_focus_search = false;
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

        let (left_pane, scope_vp, scope_rows_slot, scope_scrollbar) =
            self.mount_left_pane(&mut ctx, body, tr);
        Separator::vertical().mount(&mut ctx, body);
        let (search_slot, search_handle, list_host, list_rows_slot, list_scrollbar, connect_host) =
            self.mount_right_pane(&mut ctx, body, should_focus_search, tr);
        self.mount_footer(&mut ctx, footer, tr);

        let search_node = search_handle.text_node();
        self.mounted_modal = Some(modal_handle);
        self.left_pane = Some(left_pane);
        self.scope_vp = Some(scope_vp);
        self.scope_rows_slot = Some(scope_rows_slot);
        self.scope_scrollbar = Some(scope_scrollbar);
        self.search_slot = Some(search_slot);
        self.search_input = Some(search_handle);
        self.list_host = Some(list_host);
        self.list_rows_slot = Some(list_rows_slot);
        self.list_scrollbar = Some(list_scrollbar);
        self.connect_host = Some(connect_host);
        self.last_theme = Some(theme.as_ref().clone());
        self.last_theme_config = Some(theme.config);
        self.last_locale = Some(tr.locale());
        self.last_viewport = viewport;
        self.last_left_sig = Some(self.current_left_signature());
        self.has_mounted_once = true;
        self.dirty = false;

        if should_focus_search {
            self.pending_focus_search = !ctx.window.focus_node(search_node, false);
        } else {
            self.pending_focus_search = false;
        }
    }

    fn current_left_signature(&self) -> LeftPaneSignature {
        LeftPaneSignature {
            items: self.left_items.clone(),
            active_target: self.active_target.clone(),
            scope_scroll_offset: self.scope_scroll_offset,
            catalog_gen: self.catalog.generation(),
            venue_states: VenueId::ALL
                .iter()
                .map(|&v| {
                    let (state, needs_creds) = &self.last_venue_snapshot[v as usize];
                    (v, state.clone(), *needs_creds)
                })
                .collect(),
        }
    }

    fn mount_left_pane(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        tr: &Translate,
    ) -> (NodeId, NodeId, NodeId, OverlayScrollbarHandle) {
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

        ctx.mount_text(
            left_pane,
            tr.text("shell.selector.scopes"),
            TextRole::Meta,
            palette.text_muted,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(sp.sm, sp.xxs))
                .flex_shrink(0.0),
        );

        let scope_vp = ctx.mount_box(
            left_pane,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let scope_rows_slot = ctx.mount_box(
            scope_vp,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(0.0), sp.xs)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let sb_q = Rc::clone(&self.actions);
        let scope_scrollbar = OverlayScrollbar::vertical().mount(ctx, scope_vp, move |next_off| {
            let next_row = (next_off / ROW_HEIGHT).round().max(0.0) as usize;
            sb_q.borrow_mut()
                .push(TradingAction::SetScopeScrollOffset(next_row));
        });

        {
            let mut st = self.scope_sync_state.borrow_mut();
            st.items = self.left_items.clone();
            st.offset = self.scope_scroll_offset;
            st.slot_h = 0.0;
            st.gap_px = sp.xs.0;
        }
        let st_lay = Rc::clone(&self.scope_sync_state);
        let sb_lay = scope_scrollbar.clone();
        ctx.window.on_layout_change(scope_vp, move |_geom, win| {
            let slot_h = win.node_screen_rect(scope_vp).size.height.0;
            let mut st = st_lay.borrow_mut();
            st.slot_h = slot_h;
            sync_scope_scrollbar(win, &sb_lay, &st);
        });

        self.mount_scope_contents(ctx, scope_rows_slot, tr);
        {
            let st = self.scope_sync_state.borrow();
            sync_scope_scrollbar(ctx.window, &scope_scrollbar, &st);
        }

        (left_pane, scope_vp, scope_rows_slot, scope_scrollbar)
    }

    fn mount_scope_contents(
        &self,
        ctx: &mut UiContext<'_>,
        scope_rows_slot: NodeId,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;

        if self.left_items.is_empty() {
            ctx.mount_text(
                scope_rows_slot,
                tr.text("shell.selector.all_disconnected_title"),
                TextRole::Meta,
                palette.text_muted,
                LayoutStyle::default().padding(LogicalEdges::xy(sp.sm, sp.sm)),
            );
            return;
        }

        let mut last_header_venue: Option<VenueId> = None;
        for item in self.left_items.iter().skip(self.scope_scroll_offset) {
            match item {
                LeftItem::VenueHeader(venue) => {
                    last_header_venue = Some(*venue);
                    let (state, needs_creds) = &self.last_venue_snapshot[*venue as usize];
                    mount_venue_header_row(ctx, scope_rows_slot, *venue, state, *needs_creds, tr);
                }
                LeftItem::Scope(scope) => {
                    if last_header_venue != Some(scope.route.venue) {
                        last_header_venue = Some(scope.route.venue);
                        let (state, needs_creds) =
                            &self.last_venue_snapshot[scope.route.venue as usize];
                        mount_venue_header_row(
                            ctx,
                            scope_rows_slot,
                            scope.route.venue,
                            state,
                            *needs_creds,
                            tr,
                        );
                    }
                    self.mount_scope_row(ctx, scope_rows_slot, scope, tr);
                }
                LeftItem::UnloadedVenue(venue) => {
                    last_header_venue = None;
                    let (state, needs_creds) = &self.last_venue_snapshot[*venue as usize];
                    let is_active =
                        self.active_target.as_ref() == Some(&ActiveTarget::UnloadedVenue(*venue));
                    let v = *venue;
                    let q = Rc::clone(&self.actions);
                    mount_left_venue_row(
                        ctx,
                        scope_rows_slot,
                        v,
                        state,
                        *needs_creds,
                        is_active,
                        ROW_HEIGHT,
                        tr,
                        move || {
                            q.borrow_mut().push(TradingAction::SelectUnloadedVenue(v));
                        },
                    );
                }
            }
        }
    }

    fn mount_scope_row(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        scope: &ScopeDescriptor,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let is_active =
            matches!(&self.active_target, Some(ActiveTarget::Scope(cur)) if cur == &scope.route);
        let row_vis = if is_active {
            VisualStyle::default()
                .with_background(palette.accent_soft)
                .with_radius(ctx.theme.radius.base)
                .with_border(px(1.0), palette.accent_border)
        } else {
            VisualStyle::default().with_radius(ctx.theme.radius.base)
        };

        let row = ctx.mount_box(
            parent,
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

    fn mount_right_pane(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        search_focused: bool,
        tr: &Translate,
    ) -> (
        NodeId,
        SearchInputHandle,
        NodeId,
        NodeId,
        OverlayScrollbarHandle,
        NodeId,
    ) {
        let sp = ctx.theme.spacing;
        let is_scope_active = matches!(self.active_target, Some(ActiveTarget::Scope(_)));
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

        let search_slot = ctx.mount_box(
            right_pane,
            search_slot_layout(is_scope_active),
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
            .disabled(!is_scope_active)
            .focused(search_focused)
            .a11y_label(placeholder)
            .mount_with(
                ctx,
                search_slot,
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
            list_host_layout(is_scope_active),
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

        let list_rows_slot = ctx.mount_box(
            list_host,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(0.0), px(1.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let sb_q = Rc::clone(&self.actions);
        let list_scrollbar = OverlayScrollbar::vertical().mount(ctx, list_host, move |next_off| {
            let next_row = (next_off / ROW_HEIGHT).round().max(0.0) as usize;
            sb_q.borrow_mut()
                .push(TradingAction::SetRowScrollOffset(next_row));
        });

        self.list_sync_state
            .set((self.filtered.len(), self.scroll_offset, 0.0));
        let st_lay = Rc::clone(&self.list_sync_state);
        let sb_lay = list_scrollbar.clone();
        ctx.window.on_layout_change(list_host, move |_geom, win| {
            let slot_h = win.node_screen_rect(list_host).size.height.0;
            let (len, offset, _) = st_lay.get();
            st_lay.set((len, offset, slot_h));
            sync_list_scrollbar(win, &sb_lay, len, offset, slot_h);
        });

        let connect_host = ctx.mount_box(
            right_pane,
            connect_host_layout(!is_scope_active),
            VisualStyle::default(),
        );

        if is_scope_active {
            self.mount_list_contents(ctx, list_rows_slot, tr);
            sync_list_scrollbar(
                ctx.window,
                &list_scrollbar,
                self.filtered.len(),
                self.scroll_offset,
                0.0,
            );
        } else {
            sync_list_scrollbar(ctx.window, &list_scrollbar, 0, 0, 0.0);
            self.mount_unloaded_connect(ctx, connect_host, tr);
        }

        (
            search_slot,
            search_handle,
            list_host,
            list_rows_slot,
            list_scrollbar,
            connect_host,
        )
    }

    fn mount_unloaded_connect(&self, ctx: &mut UiContext<'_>, parent: NodeId, tr: &Translate) {
        if let Some(ActiveTarget::UnloadedVenue(venue)) = self.active_target {
            let (state, needs_creds) = &self.last_venue_snapshot[venue as usize];
            let q = Rc::clone(&self.actions);
            mount_venue_connect_panel(
                ctx,
                parent,
                venue,
                state,
                *needs_creds,
                &self.network,
                tr,
                move |req| {
                    q.borrow_mut().push(TradingAction::ShellRequest(req));
                },
            );
        } else {
            EmptyState::new(tr.text("shell.selector.all_disconnected_title"))
                .description(tr.text("shell.selector.all_disconnected_hint"))
                .icon(Some(IconName::WifiSlash))
                .mount(ctx, parent);
        }
    }

    fn mount_list_contents(&self, ctx: &mut UiContext<'_>, list_rows_slot: NodeId, tr: &Translate) {
        if self.filtered.is_empty() {
            EmptyState::new(tr.text("shell.selector.no_instruments"))
                .icon(Some(IconName::Search))
                .mount(ctx, list_rows_slot);
        } else {
            let cap = self.effective_row_cap();
            let start = self
                .scroll_offset
                .min(self.filtered.len().saturating_sub(1));
            let end = (start + cap).min(self.filtered.len());
            for (offset, listing) in self.filtered[start..end].iter().enumerate() {
                let idx = start + offset;
                let is_selected = self.selected_index == Some(idx);
                self.mount_listing_row(ctx, list_rows_slot, idx, listing, is_selected);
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
        let primary_layout = if listing.description.is_some() {
            LayoutStyle::default().flex_shrink(0.0)
        } else {
            LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0)
        };
        ctx.mount_text_styled(left, listing.key.symbol.clone(), name_style, primary_layout);

        if let Some(desc) = &listing.description {
            let mut desc_style = ctx.theme.text_style(TextRole::Meta, palette.text_muted);
            desc_style.wrap = TextWrap::NoWrap;
            desc_style.overflow = TextOverflow::Ellipsis;
            desc_style.max_lines = Some(1);
            ctx.mount_text_styled(
                left,
                desc.clone(),
                desc_style,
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

        let kind_label = match listing.kind() {
            InstrumentKind::Spot => SmolStr::new_static("SPOT"),
            InstrumentKind::Perpetual => SmolStr::new_static("PERP"),
            InstrumentKind::Future => SmolStr::new_static("FUT"),
            InstrumentKind::Option => SmolStr::new_static("OPT"),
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
                    && self.request.capability.kind_filter.matches(listing.kind())
            })
            .count()
    }

    fn recompute_filtered(&mut self, prefer_current: bool) {
        let Some(ActiveTarget::Scope(route)) = &self.active_target else {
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
        for listing in self.catalog.listings_for_route(route) {
            if listing.status != ListingStatus::Trading {
                continue;
            }
            if !listing
                .capabilities
                .contains(self.request.capability.required_capability)
            {
                continue;
            }
            if !self.request.capability.kind_filter.matches(listing.kind()) {
                continue;
            }

            if let Some(pat) = &pattern {
                let mut best: Option<u32> = None;
                for field in [
                    Some(listing.key.symbol.as_str()),
                    Some(listing.native_symbol.as_str()),
                    Some(listing.base()),
                    Some(listing.quote()),
                    listing.description.as_deref(),
                ]
                .into_iter()
                .flatten()
                {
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
        let cap = self.effective_row_cap();
        if idx < self.scroll_offset {
            self.scroll_offset = idx;
        } else if idx >= self.scroll_offset + cap {
            self.scroll_offset = idx + 1 - cap;
        }
        let max_offset = self.filtered.len().saturating_sub(cap);
        self.scroll_offset = self.scroll_offset.min(max_offset);
    }

    fn effective_row_cap(&self) -> usize {
        let slot_h = self.list_sync_state.get().2;
        if slot_h > 0.5 {
            ((slot_h / ROW_HEIGHT).floor() as usize).clamp(1, VISIBLE_ROWS)
        } else {
            VISIBLE_ROWS
        }
    }

    fn effective_scope_max_offset(&self) -> usize {
        let state = self.scope_sync_state.borrow();
        if state.slot_h > 0.5 {
            scope_max_offset_and_cap(&self.left_items, state.slot_h, state.gap_px).0
        } else {
            self.left_items.len().saturating_sub(1)
        }
    }
}

fn search_slot_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn list_host_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .min_size(px(0.0), px(0.0))
            .relative()
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

fn connect_host_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .min_size(px(0.0), px(0.0))
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

pub fn snapshot_venue_states(
    venue_directory: &dyn VenueDirectory,
) -> [(VenueLoadState, bool); VenueId::ALL.len()] {
    std::array::from_fn(|idx| {
        let venue = VenueId::ALL[idx];
        (
            venue_directory.venue_state(venue),
            venue_directory.needs_credentials(venue),
        )
    })
}

fn static_scope_matches_kind(scope: &str, filter: InstrumentKindFilter) -> bool {
    match filter {
        InstrumentKindFilter::All => true,
        InstrumentKindFilter::SpotOnly => matches!(scope, "spot" | "core-spot" | "us"),
        InstrumentKindFilter::PerpetualOnly | InstrumentKindFilter::DerivativesOnly => {
            matches!(scope, "usd-m-perp" | "swap" | "core-perp")
        }
        InstrumentKindFilter::Kind(InstrumentKind::Spot) => {
            matches!(scope, "spot" | "core-spot" | "us")
        }
        InstrumentKindFilter::Kind(InstrumentKind::Perpetual) => {
            matches!(scope, "usd-m-perp" | "swap" | "core-perp")
        }
        InstrumentKindFilter::Kind(InstrumentKind::Future | InstrumentKind::Option) => {
            scope == "swap"
        }
        InstrumentKindFilter::Kind(InstrumentKind::Outcome) => {
            matches!(scope, "predict" | "outcome-core")
        }
    }
}

fn loaded_scope_matches_kind(
    catalog: &CatalogSnapshot,
    scope: &ScopeDescriptor,
    capability: InstrumentCapabilitySpec,
) -> bool {
    if capability.kind_filter == InstrumentKindFilter::All {
        return true;
    }
    let mut has_any = false;
    for listing in catalog.listings_for_route(&scope.route) {
        has_any = true;
        if listing.status == ListingStatus::Trading
            && listing
                .capabilities
                .contains(capability.required_capability)
            && capability.kind_filter.matches(listing.kind())
        {
            return true;
        }
    }
    if has_any {
        false
    } else {
        static_scope_matches_kind(scope.route.scope.as_str(), capability.kind_filter)
    }
}

fn compute_left_items(
    catalog: &CatalogSnapshot,
    venue_states: &[(VenueLoadState, bool); VenueId::ALL.len()],
    capability: InstrumentCapabilitySpec,
) -> (Vec<LeftItem>, Vec<ScopeDescriptor>) {
    let mut left_items = Vec::new();
    let mut offered_scopes = Vec::new();

    for venue in VenueId::ALL {
        if !capability.accepts_venue(venue) {
            continue;
        }
        if matches!(venue_states[venue as usize].0, VenueLoadState::Loaded) {
            let mut scopes: Vec<ScopeDescriptor> = catalog
                .scopes()
                .iter()
                .filter(|scope| {
                    scope.route.venue == venue
                        && scope.has_catalog
                        && scope.capabilities.contains(capability.required_capability)
                        && loaded_scope_matches_kind(catalog, scope, capability)
                })
                .cloned()
                .collect();
            scopes.sort_by(|a, b| a.route.scope.cmp(&b.route.scope));
            if !scopes.is_empty() {
                left_items.push(LeftItem::VenueHeader(venue));
                for scope in scopes {
                    left_items.push(LeftItem::Scope(scope.clone()));
                    offered_scopes.push(scope);
                }
            }
        } else {
            let desc = venue_descriptor(venue);
            let supports = desc.scopes.iter().any(|spec| {
                spec.has_catalog
                    && spec.capabilities.contains(capability.required_capability)
                    && static_scope_matches_kind(spec.scope, capability.kind_filter)
            });
            if supports {
                left_items.push(LeftItem::UnloadedVenue(venue));
            }
        }
    }

    (left_items, offered_scopes)
}

fn resolve_initial_target(
    request: &InstrumentPickerRequest,
    offered_scopes: &[ScopeDescriptor],
    left_items: &[LeftItem],
) -> Option<ActiveTarget> {
    if let Some(current) = &request.current {
        let route = &current.listing.route;
        if offered_scopes.iter().any(|s| &s.route == route) {
            return Some(ActiveTarget::Scope(route.clone()));
        }
        if left_items
            .iter()
            .any(|it| matches!(it, LeftItem::UnloadedVenue(v) if *v == route.venue))
        {
            return Some(ActiveTarget::UnloadedVenue(route.venue));
        }
    }
    if let Some(first_scope) = offered_scopes.first() {
        return Some(ActiveTarget::Scope(first_scope.route.clone()));
    }
    left_items.iter().find_map(|it| match it {
        LeftItem::UnloadedVenue(v) => Some(ActiveTarget::UnloadedVenue(*v)),
        LeftItem::VenueHeader(_) | LeftItem::Scope(_) => None,
    })
}

fn scope_tail_item_count(items: &[LeftItem], start: usize) -> usize {
    let mut count = 0usize;
    let mut last_header: Option<VenueId> = None;
    for item in items.iter().skip(start) {
        match item {
            LeftItem::VenueHeader(v) => {
                last_header = Some(*v);
                count += 1;
            }
            LeftItem::Scope(s) => {
                if last_header != Some(s.route.venue) {
                    last_header = Some(s.route.venue);
                    count += 1;
                }
                count += 1;
            }
            LeftItem::UnloadedVenue(_) => {
                last_header = None;
                count += 1;
            }
        }
    }
    count
}

fn scope_max_offset_and_cap(items: &[LeftItem], slot_h: f32, gap_px: f32) -> (usize, usize) {
    let len = items.len();
    if len == 0 || slot_h <= 0.5 {
        return (0, 0);
    }
    let stride = ROW_HEIGHT + gap_px;
    let item_cap = ((slot_h + gap_px) / stride).floor().max(0.0) as usize;
    if item_cap == 0 {
        return (len.saturating_sub(1), 0);
    }
    let mut max_offset = len.saturating_sub(1);
    for start in 0..len {
        if scope_tail_item_count(items, start) <= item_cap {
            max_offset = start;
            break;
        }
    }
    let cap = len.saturating_sub(max_offset);
    (max_offset, cap)
}

fn sync_scope_scrollbar(
    window: &mut Window,
    scrollbar: &OverlayScrollbarHandle,
    state: &ScopeSyncState,
) {
    let len = state.items.len();
    if state.slot_h <= 0.5 || len == 0 {
        scrollbar.sync(window, 0.0, 0.0, 0.0);
        return;
    }
    let (max_offset, cap) = scope_max_offset_and_cap(&state.items, state.slot_h, state.gap_px);
    let effective_vp_len = if cap > 0 {
        cap as f32 * ROW_HEIGHT
    } else {
        state.slot_h
    };
    let clamped_off = state.offset.min(max_offset);
    scrollbar.sync(
        window,
        effective_vp_len,
        len as f32 * ROW_HEIGHT,
        clamped_off as f32 * ROW_HEIGHT,
    );
}

fn sync_list_scrollbar(
    window: &mut Window,
    scrollbar: &OverlayScrollbarHandle,
    len: usize,
    offset: usize,
    slot_h: f32,
) {
    if slot_h <= 0.5 || len == 0 {
        scrollbar.sync(window, 0.0, 0.0, 0.0);
        return;
    }
    let cap = ((slot_h / ROW_HEIGHT).floor() as usize).min(VISIBLE_ROWS);
    let effective_vp_len = if cap > 0 {
        cap as f32 * ROW_HEIGHT
    } else {
        slot_h
    };
    let max_offset = if cap > 0 {
        len.saturating_sub(cap)
    } else {
        len.saturating_sub(1)
    };
    let clamped_off = offset.min(max_offset);
    scrollbar.sync(
        window,
        effective_vp_len,
        len as f32 * ROW_HEIGHT,
        clamped_off as f32 * ROW_HEIGHT,
    );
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
