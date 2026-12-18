use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use ahash::AHashMap;
use config::schema::{DataTimeZone, NetworkSettings};
use data_core::{
    decimal::Decimal, download::LocalTranslator, error::LocalizedError, time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentSelection, ListingKey},
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventRef, PredictionEventsPage,
        PredictionEventsQuery,
    },
    venue::{CapabilityId, VenueId, venues_supporting},
};
use smol_str::{SmolStr, format_smolstr};
use time::OffsetDateTime;
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonTone},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader, RatioBar, Spinner},
        input::{SearchInput, SearchInputHandle},
        navigation::ScrollArea,
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, LogicalSize, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};
use widget::{
    descriptor::InstrumentCapabilitySpec,
    services::{InstrumentPickedCallback, InstrumentPickerRequest},
};

use crate::{
    app::{
        ai_runtime::SwappableLocalTranslator,
        services::{ShellServices, venue_display_name},
    },
    selector::venue_connect::{
        SelectorShellRequest, mount_left_venue_row, mount_venue_connect_panel,
    },
};

const MODAL_WIDTH: f32 = 960.0;
const MODAL_HEIGHT: f32 = 680.0;
const LEFT_PANE_WIDTH: f32 = 188.0;
const VENUE_ROW_HEIGHT: f32 = 28.0;
const GRID_COLUMNS: usize = 3;
const PAGE_SIZE: usize = 12;
const MAX_CARD_OPTIONS: usize = 3;
const SEARCH_DEBOUNCE_S: f64 = 0.30;
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const TRANSLATE_CARDS_PER_CHUNK: usize = 4;
const TRANSLATE_CHUNK_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TranslateButtonState {
    UnavailableInBuild,
    Translating,
    ModelUnset,
    PageLoading,
    NoContent,
    Ready,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PredictionFetchError {
    Timeout { seconds: u64 },
    Market(MarketError),
}

impl PredictionFetchError {
    pub fn localized(&self, tr: &Translate) -> SmolStr {
        match self {
            Self::Timeout { seconds } => {
                i18n::t!(tr, "error.prediction_market.timeout", seconds = seconds)
            }
            Self::Market(err) => match err {
                MarketError::Timeout => i18n::t!(
                    tr,
                    "error.prediction_market.timeout",
                    seconds = FETCH_TIMEOUT.as_secs()
                ),
                MarketError::Network { reason, .. } => {
                    tr.format(err.i18n_key(), &[("cause", reason)])
                }
                MarketError::Protocol { reason } | MarketError::InvalidRequest { reason } => {
                    tr.format(err.i18n_key(), &[("operation", reason)])
                }
                MarketError::VenueNotLoaded(venue) => {
                    let name = venue_display_name(*venue, tr);
                    tr.format("shell.selector.disconnected_hint", &[("venue", &name)])
                }
                _ => tr
                    .try_text(err.i18n_key())
                    .unwrap_or_else(|| format_smolstr!("{err}")),
            },
        }
    }
}

enum PageState {
    Idle,
    Loading,
    Ready(PredictionEventsPage),
    Failed(PredictionFetchError),
}

enum FetchMsg {
    Finished {
        generation: u64,
        result: Result<PredictionEventsPage, PredictionFetchError>,
    },
}

enum TranslateMsg {
    Chunk {
        generation: u64,
        pairs: Vec<(SmolStr, String)>,
    },
    Error {
        generation: u64,
        reason: SmolStr,
    },
    Finished {
        generation: u64,
    },
}

#[derive(Clone, Debug)]
enum PredictionAction {
    SelectVenue(VenueId),
    SelectCategory(Option<SmolStr>),
    SearchChanged(SmolStr),
    SearchSubmitted,
    TranslateClicked,
    SelectCard(PredictionEventRef),
    ConfirmCard(PredictionEventRef),
    PrevPage,
    NextPage,
    Retry,
    ShellRequest(SelectorShellRequest),
    Confirm,
    Cancel,
}

type PredictionActionQueue = Rc<RefCell<Vec<PredictionAction>>>;

pub struct PredictionSelector {
    capability: InstrumentCapabilitySpec,
    venues: Vec<VenueId>,
    active_venue: Option<VenueId>,
    active_venue_loaded: bool,
    categories: Vec<PredictionCategory>,
    active_category: Option<SmolStr>,
    search_query: SmolStr,
    debounce_remaining_s: Option<f64>,
    cursor_stack: Vec<Option<SmolStr>>,
    current_cursor: Option<SmolStr>,
    page_state: PageState,
    selected_event: Option<PredictionEventRef>,
    fetch_generation: u64,
    fetch_cancel: Option<CancellationToken>,
    fetch_rx: Option<mpsc::UnboundedReceiver<FetchMsg>>,
    translate_generation: u64,
    translate_cancel: Option<CancellationToken>,
    translate_rx: Option<mpsc::UnboundedReceiver<TranslateMsg>>,
    translation_in_flight: bool,
    translate_error: Option<SmolStr>,
    translate_card_refs: Vec<PredictionEventRef>,
    translated_titles: AHashMap<PredictionEventRef, SmolStr>,
    translated_options: AHashMap<(PredictionEventRef, usize), SmolStr>,
    on_pick: Option<InstrumentPickedCallback>,
    closed: bool,
    dirty: bool,
    pending_focus_search: bool,
    mounted_modal: Option<ModalHandle>,
    left_pane: Option<NodeId>,
    venues_host: Option<NodeId>,
    search_slot: Option<NodeId>,
    search_input: Option<SearchInputHandle>,
    second_row: Option<NodeId>,
    body_host: Option<NodeId>,
    last_theme_config: Option<ThemeConfig>,
    last_locale: Option<Locale>,
    last_viewport: LogicalSize,
    last_venue_snapshot: [(VenueLoadState, bool); VenueId::ALL.len()],
    last_network: NetworkSettings,
    has_mounted_once: bool,
    actions: PredictionActionQueue,
    shell_requests: Vec<SelectorShellRequest>,
}

impl Drop for PredictionSelector {
    fn drop(&mut self) {
        if let Some(cancel) = self.fetch_cancel.take() {
            cancel.cancel();
        }
        if let Some(cancel) = self.translate_cancel.take() {
            cancel.cancel();
        }
    }
}

impl PredictionSelector {
    pub fn new(
        request: InstrumentPickerRequest,
        services: &ShellServices,
        on_pick: InstrumentPickedCallback,
    ) -> Self {
        let last_venue_snapshot = snapshot_venue_states(services.venue_directory.as_ref());
        let last_network = services.config.current().network.clone();
        let venues = prediction_venues(request.capability);
        let initial_selected = request.current.as_ref().map(|sel| PredictionEventRef {
            route: sel.listing.route.clone(),
            event_id: sel.listing.symbol.clone(),
        });
        let active_venue = initial_selected
            .as_ref()
            .map(|ev| ev.route.venue)
            .filter(|venue| venues.contains(venue))
            .or_else(|| {
                venues
                    .iter()
                    .copied()
                    .find(|&v| matches!(last_venue_snapshot[v as usize].0, VenueLoadState::Loaded))
            })
            .or_else(|| venues.first().copied());
        let active_venue_loaded = active_venue.is_some_and(|venue| {
            matches!(
                last_venue_snapshot[venue as usize].0,
                VenueLoadState::Loaded
            )
        });

        let mut selector = Self {
            capability: request.capability,
            venues,
            active_venue,
            active_venue_loaded,
            categories: Vec::new(),
            active_category: None,
            search_query: SmolStr::new_static(""),
            debounce_remaining_s: None,
            cursor_stack: Vec::new(),
            current_cursor: None,
            page_state: PageState::Idle,
            selected_event: if active_venue_loaded {
                initial_selected
            } else {
                None
            },
            fetch_generation: 0,
            fetch_cancel: None,
            fetch_rx: None,
            translate_generation: 0,
            translate_cancel: None,
            translate_rx: None,
            translation_in_flight: false,
            translate_error: None,
            translate_card_refs: Vec::new(),
            translated_titles: AHashMap::with_capacity(PAGE_SIZE),
            translated_options: AHashMap::with_capacity(PAGE_SIZE * MAX_CARD_OPTIONS),
            on_pick: Some(on_pick),
            closed: false,
            dirty: true,
            pending_focus_search: false,
            mounted_modal: None,
            left_pane: None,
            venues_host: None,
            search_slot: None,
            search_input: None,
            second_row: None,
            body_host: None,
            last_theme_config: None,
            last_locale: None,
            last_viewport: LogicalSize::ZERO,
            last_venue_snapshot,
            last_network,
            has_mounted_once: false,
            actions: Rc::new(RefCell::new(Vec::with_capacity(8))),
            shell_requests: Vec::new(),
        };
        if selector.active_venue_loaded {
            selector.start_page_fetch(services);
        }
        selector
    }

    pub fn active_venue(&self) -> Option<VenueId> {
        self.active_venue
    }

    pub fn is_active_venue_loaded(&self) -> bool {
        self.active_venue_loaded
    }

    pub fn available_venues(&self) -> &[VenueId] {
        &self.venues
    }

    pub fn active_category(&self) -> Option<&SmolStr> {
        self.active_category.as_ref()
    }

    pub fn search_query(&self) -> &SmolStr {
        &self.search_query
    }

    pub fn page_number(&self) -> usize {
        self.cursor_stack.len() + 1
    }

    pub fn cards(&self) -> &[PredictionEventCard] {
        match &self.page_state {
            PageState::Ready(page) => &page.events,
            _ => &[],
        }
    }

    pub fn selected_event(&self) -> Option<&PredictionEventRef> {
        if !self.active_venue_loaded {
            return None;
        }
        self.selected_event.as_ref()
    }

    pub fn translated_title(&self, event: &PredictionEventRef) -> Option<&SmolStr> {
        self.translated_titles.get(event)
    }

    pub fn translated_option(&self, event: &PredictionEventRef, index: usize) -> Option<&SmolStr> {
        self.translated_options.get(&(event.clone(), index))
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.page_state, PageState::Loading)
    }

    pub fn error(&self) -> Option<&PredictionFetchError> {
        match &self.page_state {
            PageState::Failed(err) => Some(err),
            _ => None,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty || (self.pending_focus_search && self.active_venue_loaded)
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

    pub fn drain_shell_requests(&mut self) -> Vec<SelectorShellRequest> {
        std::mem::take(&mut self.shell_requests)
    }

    pub fn translate_button_state(&self, services: &ShellServices) -> TranslateButtonState {
        let has_loaded_model = services.ai_translator.loaded_model_id().is_some();
        if !SwappableLocalTranslator::is_build_supported() && !has_loaded_model {
            return TranslateButtonState::UnavailableInBuild;
        }
        if self.translation_in_flight {
            return TranslateButtonState::Translating;
        }
        if !has_loaded_model {
            return TranslateButtonState::ModelUnset;
        }
        if matches!(self.page_state, PageState::Loading) {
            return TranslateButtonState::PageLoading;
        }
        if !self.has_untranslated_content() {
            return TranslateButtonState::NoContent;
        }
        TranslateButtonState::Ready
    }

    pub fn select_venue(&mut self, venue: VenueId, services: &ShellServices) {
        if self.active_venue == Some(venue) || !self.venues.contains(&venue) {
            return;
        }
        self.cancel_translation();
        self.cancel_fetch();
        self.active_venue = Some(venue);
        let state = services.venue_directory.venue_state(venue);
        let needs_creds = services.venue_directory.needs_credentials(venue);
        self.active_venue_loaded = matches!(state, VenueLoadState::Loaded);
        self.last_venue_snapshot[venue as usize] = (state, needs_creds);
        self.categories.clear();
        self.active_category = None;
        self.debounce_remaining_s = None;
        self.cursor_stack.clear();
        self.current_cursor = None;
        self.selected_event = None;
        self.page_state = PageState::Idle;
        if self.active_venue_loaded {
            self.pending_focus_search = true;
            self.start_page_fetch(services);
        } else {
            self.pending_focus_search = false;
            self.dirty = true;
        }
    }

    pub fn select_category(&mut self, category: Option<SmolStr>, services: &ShellServices) {
        if !self.active_venue_loaded || self.active_category == category {
            return;
        }
        self.cancel_translation();
        self.active_category = category;
        self.debounce_remaining_s = None;
        self.cursor_stack.clear();
        self.current_cursor = None;
        self.selected_event = None;
        self.start_page_fetch(services);
    }

    pub fn set_search_query(&mut self, query: SmolStr) {
        if !self.active_venue_loaded || self.search_query == query {
            return;
        }
        self.cancel_translation();
        self.search_query = query;
        self.debounce_remaining_s = Some(SEARCH_DEBOUNCE_S);
        self.dirty = true;
    }

    pub fn flush_search_now(&mut self, services: &ShellServices) {
        if !self.active_venue_loaded {
            return;
        }
        self.debounce_remaining_s = None;
        self.cancel_translation();
        self.cursor_stack.clear();
        self.current_cursor = None;
        self.selected_event = None;
        self.start_page_fetch(services);
    }

    pub fn select_event(&mut self, event: PredictionEventRef) {
        if !self.active_venue_loaded {
            return;
        }
        if self.selected_event.as_ref() != Some(&event) {
            self.selected_event = Some(event);
            self.dirty = true;
        }
    }

    pub fn next_page(&mut self, services: &ShellServices) -> bool {
        if !self.active_venue_loaded {
            return false;
        }
        let next = match &self.page_state {
            PageState::Ready(page) => page.next_cursor.clone(),
            _ => None,
        };
        let Some(next_cursor) = next else {
            return false;
        };
        self.cancel_translation();
        let prev = self.current_cursor.take();
        self.cursor_stack.push(prev);
        self.current_cursor = Some(next_cursor);
        self.start_page_fetch(services);
        true
    }

    pub fn prev_page(&mut self, services: &ShellServices) -> bool {
        if !self.active_venue_loaded {
            return false;
        }
        let Some(prev) = self.cursor_stack.pop() else {
            return false;
        };
        self.cancel_translation();
        self.current_cursor = prev;
        self.start_page_fetch(services);
        true
    }

    pub fn start_translation(&mut self, services: &ShellServices, tr: &Translate) -> bool {
        if !self.active_venue_loaded || tr.locale() == Locale::En {
            return false;
        }
        if self.translate_button_state(services) != TranslateButtonState::Ready {
            return false;
        }
        let cards: Vec<PredictionEventCard> = match &self.page_state {
            PageState::Ready(page) => page.events.clone(),
            _ => return false,
        };
        if cards.is_empty() {
            return false;
        }

        self.cancel_translation();
        self.translate_generation = self.translate_generation.wrapping_add(1).max(1);
        let generation = self.translate_generation;
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        self.translate_cancel = Some(cancel);
        self.translation_in_flight = true;
        self.translate_error = None;
        self.translate_card_refs = cards.iter().map(|c| c.event.clone()).collect();
        self.dirty = true;

        let (tx, rx) = mpsc::unbounded_channel();
        self.translate_rx = Some(rx);

        let translator = Arc::clone(&services.ai_translator);
        let target_lang = SmolStr::new_static(tr.locale().as_str());
        let existing_titles = self.translated_titles.clone();
        let existing_options = self.translated_options.clone();

        services.runtime.spawn(async move {
            for chunk_start in (0..cards.len()).step_by(TRANSLATE_CARDS_PER_CHUNK) {
                if task_cancel.is_cancelled() {
                    break;
                }
                let chunk_end = (chunk_start + TRANSLATE_CARDS_PER_CHUNK).min(cards.len());
                let batch_items = build_chunk_translation_items(
                    &cards[chunk_start..chunk_end],
                    chunk_start,
                    &existing_titles,
                    &existing_options,
                );
                if batch_items.is_empty() {
                    continue;
                }

                let call = timeout(
                    TRANSLATE_CHUNK_TIMEOUT,
                    LocalTranslator::translate_batch(
                        translator.as_ref(),
                        target_lang.as_str(),
                        batch_items,
                    ),
                );
                let outcome = tokio::select! {
                    biased;
                    () = task_cancel.cancelled() => break,
                    res = call => res,
                };
                match outcome {
                    Ok(Ok(pairs)) => {
                        if tx.send(TranslateMsg::Chunk { generation, pairs }).is_err() {
                            return;
                        }
                    }
                    Ok(Err(reason)) => {
                        let _ = tx.send(TranslateMsg::Error { generation, reason });
                        break;
                    }
                    Err(_) => {
                        let _ = tx.send(TranslateMsg::Error {
                            generation,
                            reason: SmolStr::new_static("translation timed out after 20s"),
                        });
                        break;
                    }
                }
            }
            let _ = tx.send(TranslateMsg::Finished { generation });
        });
        true
    }

    pub fn cancel_translation(&mut self) {
        if let Some(cancel) = self.translate_cancel.take() {
            cancel.cancel();
        }
        self.translate_generation = self.translate_generation.wrapping_add(1).max(1);
        self.translate_rx = None;
        self.translate_card_refs.clear();
        if self.translation_in_flight || self.translate_error.is_some() {
            self.translation_in_flight = false;
            self.translate_error = None;
            self.dirty = true;
        }
    }

    pub fn confirm(&mut self) -> Option<InstrumentSelection> {
        if !self.active_venue_loaded {
            return None;
        }
        let event = self.selected_event.clone()?;
        self.cancel_fetch();
        self.cancel_translation();
        let selection = InstrumentSelection::new(ListingKey::new(event.route, event.event_id));
        self.closed = true;
        self.dirty = true;
        if let Some(callback) = self.on_pick.take() {
            callback(selection.clone());
        }
        Some(selection)
    }

    pub fn cancel(&mut self) {
        self.cancel_fetch();
        self.cancel_translation();
        self.on_pick.take();
        self.closed = true;
        self.dirty = true;
    }

    pub fn handle_key(&mut self, code: KeyCode) -> bool {
        if self.closed {
            return false;
        }
        match code {
            KeyCode::Escape => {
                self.cancel();
                true
            }
            KeyCode::Enter => {
                if !self.active_venue_loaded {
                    return true;
                }
                if self.selected_event.is_some() {
                    let _ = self.confirm();
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    pub fn update_catalog(&mut self, services: &ShellServices) {
        self.sync_venue_states(services);
    }

    pub fn sync_venue_states(&mut self, services: &ShellServices) {
        let next_snapshot = snapshot_venue_states(services.venue_directory.as_ref());
        let next_network = services.config.current().network.clone();
        self.sync_venue_states_with_snapshot(services, next_snapshot, next_network);
    }

    pub fn sync_venue_states_with_snapshot(
        &mut self,
        services: &ShellServices,
        next_snapshot: [(VenueLoadState, bool); VenueId::ALL.len()],
        next_network: NetworkSettings,
    ) {
        let next_venues = prediction_venues(self.capability);
        let now_loaded = self
            .active_venue
            .is_some_and(|venue| matches!(next_snapshot[venue as usize].0, VenueLoadState::Loaded));

        let venues_changed = next_venues != self.venues;
        let states_changed = next_snapshot != self.last_venue_snapshot;
        let network_changed = next_network != self.last_network;
        let active_loaded_changed = now_loaded != self.active_venue_loaded;

        if !venues_changed && !states_changed && !network_changed && !active_loaded_changed {
            return;
        }

        self.venues = next_venues;
        self.last_venue_snapshot = next_snapshot;
        self.last_network = next_network;

        if !self.active_venue.is_some_and(|v| self.venues.contains(&v)) {
            self.active_venue = self
                .venues
                .iter()
                .copied()
                .find(|&v| {
                    matches!(
                        self.last_venue_snapshot[v as usize].0,
                        VenueLoadState::Loaded
                    )
                })
                .or_else(|| self.venues.first().copied());
        }

        let target_loaded = self.active_venue.is_some_and(|venue| {
            matches!(
                self.last_venue_snapshot[venue as usize].0,
                VenueLoadState::Loaded
            )
        });
        let was_loaded = self.active_venue_loaded;
        self.active_venue_loaded = target_loaded;

        if !was_loaded && target_loaded {
            self.pending_focus_search = true;
            self.start_page_fetch(services);
        } else if was_loaded && !target_loaded {
            self.pending_focus_search = false;
            self.cancel_fetch();
            self.cancel_translation();
            self.categories.clear();
            self.active_category = None;
            self.debounce_remaining_s = None;
            self.cursor_stack.clear();
            self.current_cursor = None;
            self.selected_event = None;
            self.page_state = PageState::Idle;
            self.dirty = true;
        } else {
            self.dirty = true;
        }
    }

    pub fn tick(&mut self, services: &ShellServices, tr: &Translate, dt_s: f64) -> bool {
        if self.closed {
            return false;
        }

        let mut changed = false;

        if let Some(remaining) = self.debounce_remaining_s.as_mut() {
            *remaining -= dt_s.max(0.0);
            if *remaining <= 0.0 {
                self.debounce_remaining_s = None;
                if self.active_venue_loaded {
                    self.cursor_stack.clear();
                    self.current_cursor = None;
                    self.selected_event = None;
                    self.start_page_fetch(services);
                    changed = true;
                }
            }
        }

        if let Some(rx) = &mut self.fetch_rx {
            while let Ok(msg) = rx.try_recv() {
                let FetchMsg::Finished { generation, result } = msg;
                if generation != self.fetch_generation {
                    continue;
                }
                self.fetch_cancel = None;
                match result {
                    Ok(page) => {
                        if !page.categories.is_empty() {
                            self.categories = page.categories.clone();
                        }
                        self.page_state = PageState::Ready(page);
                    }
                    Err(err) => {
                        self.page_state = PageState::Failed(err);
                    }
                }
                self.dirty = true;
                changed = true;
            }
        }

        let mut translate_done = false;
        if let Some(rx) = &mut self.translate_rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    TranslateMsg::Chunk { generation, pairs } => {
                        if generation != self.translate_generation {
                            continue;
                        }
                        for (key, value) in pairs {
                            let trimmed = value.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Some(idx_str) = key.as_str().strip_prefix("t:")
                                && let Ok(card_idx) = idx_str.parse::<usize>()
                                && let Some(ev_ref) = self.translate_card_refs.get(card_idx)
                            {
                                self.translated_titles
                                    .insert(ev_ref.clone(), SmolStr::new(trimmed));
                            } else if let Some(rest) = key.as_str().strip_prefix("o:")
                                && let Some((card_s, opt_s)) = rest.split_once(':')
                                && let (Ok(card_idx), Ok(opt_idx)) =
                                    (card_s.parse::<usize>(), opt_s.parse::<usize>())
                                && let Some(ev_ref) = self.translate_card_refs.get(card_idx)
                            {
                                self.translated_options
                                    .insert((ev_ref.clone(), opt_idx), SmolStr::new(trimmed));
                            }
                        }
                        self.dirty = true;
                        changed = true;
                    }
                    TranslateMsg::Error { generation, reason } => {
                        if generation != self.translate_generation {
                            continue;
                        }
                        self.translate_error = Some(reason);
                        self.dirty = true;
                        changed = true;
                    }
                    TranslateMsg::Finished { generation } => {
                        if generation != self.translate_generation {
                            continue;
                        }
                        translate_done = true;
                        self.dirty = true;
                        changed = true;
                    }
                }
            }
        }
        if translate_done {
            self.translation_in_flight = false;
            self.translate_cancel = None;
            self.translate_rx = None;
        }

        let pending: Vec<PredictionAction> = self.actions.borrow_mut().drain(..).collect();
        for action in pending {
            if self.closed {
                break;
            }
            changed = true;
            match action {
                PredictionAction::SelectVenue(venue) => self.select_venue(venue, services),
                PredictionAction::SelectCategory(cat) => self.select_category(cat, services),
                PredictionAction::SearchChanged(next) => self.set_search_query(next),
                PredictionAction::SearchSubmitted => {
                    if !self.active_venue_loaded {
                        continue;
                    }
                    if self.debounce_remaining_s.is_some() {
                        self.flush_search_now(services);
                    } else if self.selected_event.is_some() {
                        let _ = self.confirm();
                    }
                }
                PredictionAction::TranslateClicked => {
                    let _ = self.start_translation(services, tr);
                }
                PredictionAction::SelectCard(ev) => self.select_event(ev),
                PredictionAction::ConfirmCard(ev) => {
                    if self.active_venue_loaded {
                        self.selected_event = Some(ev);
                        let _ = self.confirm();
                    }
                }
                PredictionAction::PrevPage => {
                    let _ = self.prev_page(services);
                }
                PredictionAction::NextPage => {
                    let _ = self.next_page(services);
                }
                PredictionAction::Retry => {
                    if self.active_venue_loaded {
                        self.cancel_translation();
                        self.start_page_fetch(services);
                    }
                }
                PredictionAction::ShellRequest(req) => {
                    self.shell_requests.push(req);
                }
                PredictionAction::Confirm => {
                    if self.active_venue_loaded {
                        let _ = self.confirm();
                    }
                }
                PredictionAction::Cancel => {
                    self.cancel();
                }
            }
        }

        changed
    }

    pub fn unmount(&mut self, window: &mut Window) {
        if let Some(handle) = self.mounted_modal.take() {
            let _ = window.close_overlay_immediately(handle.id());
        }
        self.left_pane = None;
        self.venues_host = None;
        self.search_slot = None;
        self.search_input = None;
        self.second_row = None;
        self.body_host = None;
    }

    pub fn unmount_animated(&mut self, window: &mut Window, _theme: &Theme) {
        if let Some(handle) = self.mounted_modal.take() {
            let _ = handle.dismiss(window);
        }
        self.left_pane = None;
        self.venues_host = None;
        self.search_slot = None;
        self.search_input = None;
        self.second_row = None;
        self.body_host = None;
    }

    pub fn rebuild(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        services: &ShellServices,
        tr: &Translate,
    ) {
        if self.closed {
            self.unmount(window);
            self.dirty = false;
            return;
        }

        let viewport = window.viewport();
        let data_tz = services.config.current().data_time_zone;
        let network = services.config.current().network.clone();
        let translate_state = self.translate_button_state(services);
        let is_loaded = self.active_venue_loaded;
        let show_second_row =
            is_loaded && (!self.categories.is_empty() || tr.locale() != Locale::En);

        let can_patch_in_place = self
            .mounted_modal
            .as_ref()
            .is_some_and(|handle| window.is_alive(handle.panel()))
            && self.left_pane.is_some_and(|node| window.is_alive(node))
            && self.venues_host.is_some_and(|node| window.is_alive(node))
            && self.search_slot.is_some_and(|node| window.is_alive(node))
            && self.second_row.is_some_and(|node| window.is_alive(node))
            && self.body_host.is_some_and(|node| window.is_alive(node))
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
                if is_loaded
                    && self.pending_focus_search
                    && let Some(search) = &self.search_input
                    && window.focus_node(search.text_node(), false)
                {
                    self.pending_focus_search = false;
                }
                return;
            }
            if let Some(search_slot) = self.search_slot {
                let _ = window.set_layout_style(search_slot, search_slot_layout(is_loaded));
            }
            if let Some(search) = &mut self.search_input {
                search.set_disabled(window, !is_loaded, theme);
                if is_loaded && search.value(window) != self.search_query.as_str() {
                    search.set_value(window, self.search_query.as_str(), false);
                }
                if is_loaded && self.pending_focus_search {
                    if window.focus_node(search.text_node(), false) {
                        self.pending_focus_search = false;
                    }
                } else if !is_loaded
                    && window.focused_node() == Some(search.text_node())
                    && let Some(modal) = self.mounted_modal()
                {
                    let _ = window.focus_node(modal, false);
                }
            }
            if let Some(venues_host) = self.venues_host {
                window.clear_children(venues_host);
                let mut ctx = UiContext::new(window, Arc::clone(theme));
                self.mount_venues_column(&mut ctx, venues_host, tr);
            }
            if let Some(second_row) = self.second_row {
                let _ = window.set_layout_style(
                    second_row,
                    second_row_layout(show_second_row, theme.spacing.sm),
                );
                window.clear_children(second_row);
                if show_second_row {
                    let mut ctx = UiContext::new(window, Arc::clone(theme));
                    self.mount_second_row_contents(&mut ctx, second_row, translate_state, tr);
                }
            }
            if let Some(body_host) = self.body_host {
                window.clear_children(body_host);
                let mut ctx = UiContext::new(window, Arc::clone(theme));
                self.mount_body_contents(&mut ctx, body_host, &network, data_tz, tr);
            }
            if let Some(footer) = self.mounted_modal.as_ref().and_then(ModalHandle::footer) {
                window.clear_children(footer);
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
        let should_focus_search = is_loaded
            && (!self.has_mounted_once || was_search_focused || self.pending_focus_search);
        self.pending_focus_search = false;
        self.unmount(window);

        let modal_w = if viewport.width.value() > 0.0 {
            (viewport.width.value() - 24.0).clamp(760.0, MODAL_WIDTH)
        } else {
            MODAL_WIDTH
        };
        let modal_h = if viewport.height.value() > 0.0 {
            (viewport.height.value() - 24.0).clamp(380.0, MODAL_HEIGHT)
        } else {
            MODAL_HEIGHT
        };

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let dismiss_q = Rc::clone(&self.actions);
        let modal_handle = ModalShell::new(tr.text("shell.selector.prediction_title"))
            .preset(ModalPreset::SplitPicker)
            .width(px(modal_w))
            .max_height(px(modal_h))
            .show_footer(true)
            .animate_enter(!self.has_mounted_once)
            .mount(
                &mut ctx,
                Some(Box::new(move |_, _| {
                    dismiss_q.borrow_mut().push(PredictionAction::Cancel);
                })),
            );
        let modal = modal_handle.panel();
        let body = modal_handle.body();
        let footer = modal_handle
            .footer()
            .expect("prediction selector modal has footer");

        let sp = ctx.theme.spacing;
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
                .padding(LogicalEdges::xy(sp.lg, px(0.0)))
                .align_center()
                .justify_between(),
        );

        let key_q = Rc::clone(&self.actions);
        ctx.window
            .on_event(modal, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::KeyDown {
                    key: KeyCode::Enter,
                    ..
                } = ev.event
                {
                    key_q.borrow_mut().push(PredictionAction::Confirm);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let (left_pane, venues_host) = self.mount_left_pane(&mut ctx, body, tr);
        Separator::vertical().mount(&mut ctx, body);

        let right_pane = ctx.mount_box(
            body,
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
            search_slot_layout(is_loaded),
            VisualStyle::default(),
        );
        let placeholder = tr.text("shell.selector.search_events_placeholder");
        let change_q = Rc::clone(&self.actions);
        let submit_q = Rc::clone(&self.actions);
        let search_handle = SearchInput::new(self.search_query.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .disabled(!is_loaded)
            .focused(should_focus_search)
            .a11y_label(placeholder)
            .mount_with(
                &mut ctx,
                search_slot,
                move |next| {
                    change_q
                        .borrow_mut()
                        .push(PredictionAction::SearchChanged(next));
                },
                move |_| {
                    submit_q
                        .borrow_mut()
                        .push(PredictionAction::SearchSubmitted);
                },
            );

        let second_row = ctx.mount_box(
            right_pane,
            second_row_layout(show_second_row, sp.sm),
            VisualStyle::default(),
        );
        if show_second_row {
            self.mount_second_row_contents(&mut ctx, second_row, translate_state, tr);
        }

        let body_host = ctx.mount_box(
            right_pane,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        self.mount_body_contents(&mut ctx, body_host, &network, data_tz, tr);
        self.mount_footer(&mut ctx, footer, tr);

        let search_node = search_handle.text_node();
        self.mounted_modal = Some(modal_handle);
        self.left_pane = Some(left_pane);
        self.venues_host = Some(venues_host);
        self.search_slot = Some(search_slot);
        self.search_input = Some(search_handle);
        self.second_row = Some(second_row);
        self.body_host = Some(body_host);
        self.last_theme_config = Some(theme.config);
        self.last_locale = Some(tr.locale());
        self.last_viewport = viewport;
        self.has_mounted_once = true;
        self.dirty = false;

        if should_focus_search {
            self.pending_focus_search = !ctx.window.focus_node(search_node, false);
        } else {
            self.pending_focus_search = false;
        }
    }

    fn mount_left_pane(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        tr: &Translate,
    ) -> (NodeId, NodeId) {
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

        ctx.mount_text(
            left_pane,
            tr.text("shell.connection_center.section_venues"),
            TextRole::Meta,
            palette.text_muted,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(sp.sm, sp.xxs))
                .flex_shrink(0.0),
        );

        let venues_host = ctx.mount_box(
            left_pane,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(0.0), sp.xs)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        self.mount_venues_column(ctx, venues_host, tr);
        (left_pane, venues_host)
    }

    fn mount_venues_column(&self, ctx: &mut UiContext<'_>, venues_host: NodeId, tr: &Translate) {
        for &venue in &self.venues {
            let (state, needs_creds) = &self.last_venue_snapshot[venue as usize];
            let is_active = self.active_venue == Some(venue);
            let q = Rc::clone(&self.actions);
            mount_left_venue_row(
                ctx,
                venues_host,
                venue,
                state,
                *needs_creds,
                is_active,
                VENUE_ROW_HEIGHT,
                tr,
                move || {
                    q.borrow_mut().push(PredictionAction::SelectVenue(venue));
                },
            );
        }
    }

    fn mount_second_row_contents(
        &self,
        ctx: &mut UiContext<'_>,
        row: NodeId,
        translate_state: TranslateButtonState,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let show_translate = tr.locale() != Locale::En;
        if self.categories.is_empty() && !show_translate {
            return;
        }

        let cats_row = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        if !self.categories.is_empty() {
            let all_q = Rc::clone(&self.actions);
            Button::new(tr.text("shell.selector.prediction_scope_all"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .active(self.active_category.is_none())
                .mount_with(ctx, cats_row, move || {
                    all_q
                        .borrow_mut()
                        .push(PredictionAction::SelectCategory(None));
                });

            for cat in self.categories.iter().take(6) {
                let is_active = self.active_category.as_ref() == Some(&cat.key);
                let key = cat.key.clone();
                let q = Rc::clone(&self.actions);
                Button::new(truncate_chars(&cat.label, 14))
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .active(is_active)
                    .mount_with(ctx, cats_row, move || {
                        q.borrow_mut()
                            .push(PredictionAction::SelectCategory(Some(key.clone())));
                    });
            }
        }

        if show_translate {
            let right = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .flex_shrink(0.0)
                    .align_center()
                    .gap(sp.sm, px(0.0)),
                VisualStyle::default(),
            );

            let status_hint = match translate_state {
                TranslateButtonState::UnavailableInBuild => {
                    Some(tr.text("prediction_selector.translate_tooltip_unavailable"))
                }
                TranslateButtonState::ModelUnset => {
                    Some(tr.text("prediction_selector.translate_tooltip_model_unset"))
                }
                TranslateButtonState::PageLoading => {
                    Some(tr.text("prediction_selector.translate_tooltip_page_loading"))
                }
                TranslateButtonState::NoContent => {
                    Some(tr.text("prediction_selector.translate_tooltip_no_content"))
                }
                TranslateButtonState::Translating => None,
                TranslateButtonState::Ready => self.translate_error.clone(),
            };

            if let Some(hint) = status_hint {
                let hint_color = if self.translate_error.is_some()
                    && translate_state == TranslateButtonState::Ready
                {
                    palette.warning
                } else {
                    palette.text_muted
                };
                ctx.mount_text(
                    right,
                    truncate_chars(&hint, 32),
                    TextRole::Meta,
                    hint_color,
                    LayoutStyle::default().flex_shrink(0.0),
                );
            }

            if translate_state == TranslateButtonState::Translating {
                Spinner::new(px(14.0)).mount(ctx, right);
            }

            let btn_label = if translate_state == TranslateButtonState::Translating {
                tr.text("shell.selector.translating_events")
            } else {
                tr.text("shell.selector.translate_events")
            };
            let btn_q = Rc::clone(&self.actions);
            Button::new(btn_label)
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .leading_icon(IconName::Globe)
                .active(translate_state == TranslateButtonState::Translating)
                .disabled(translate_state != TranslateButtonState::Ready)
                .mount_with(ctx, right, move || {
                    btn_q.borrow_mut().push(PredictionAction::TranslateClicked);
                });
        }
    }

    fn mount_body_contents(
        &self,
        ctx: &mut UiContext<'_>,
        body: NodeId,
        network: &NetworkSettings,
        data_tz: DataTimeZone,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        if !self.active_venue_loaded {
            if let Some(venue) = self.active_venue {
                let (state, needs_creds) = &self.last_venue_snapshot[venue as usize];
                let q = Rc::clone(&self.actions);
                mount_venue_connect_panel(
                    ctx,
                    body,
                    venue,
                    state,
                    *needs_creds,
                    network,
                    tr,
                    move |req| {
                        q.borrow_mut().push(PredictionAction::ShellRequest(req));
                    },
                );
            } else {
                EmptyState::new(tr.text("shell.selector.all_disconnected_title"))
                    .description(tr.text("shell.selector.all_disconnected_hint"))
                    .icon(Some(IconName::WifiSlash))
                    .mount(ctx, body);
            }
            return;
        }

        match &self.page_state {
            PageState::Idle | PageState::Loading => {
                let loading = ctx.mount_box(
                    body,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center()
                        .gap(px(0.0), sp.md),
                    VisualStyle::default(),
                );
                BrandLoader::new(px(32.0)).mount(ctx, loading);
                ctx.mount_text(
                    loading,
                    tr.text("common.loading"),
                    TextRole::Meta,
                    palette.text_muted,
                    LayoutStyle::default(),
                );
            }
            PageState::Failed(err) => {
                let err_box = ctx.mount_box(
                    body,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center()
                        .padding(LogicalEdges::all(sp.xl))
                        .gap(px(0.0), sp.md),
                    VisualStyle::default(),
                );
                let banner_wrap = ctx.mount_box(
                    err_box,
                    LayoutStyle::default().column().width(px(460.0)),
                    VisualStyle::default(),
                );
                AlertBanner::new(err.localized(tr), AlertTone::Danger).mount(ctx, banner_wrap);
                let retry_q = Rc::clone(&self.actions);
                Button::new(tr.text("common.retry"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Sm)
                    .leading_icon(IconName::Refresh)
                    .mount_with(ctx, err_box, move || {
                        retry_q.borrow_mut().push(PredictionAction::Retry);
                    });
            }
            PageState::Ready(page) => {
                if page.events.is_empty() {
                    EmptyState::new(tr.text("prediction_selector.no_matching_events"))
                        .icon(Some(IconName::Search))
                        .mount(ctx, body);
                    return;
                }

                let scroll_vp = ScrollArea::new()
                    .layout(
                        LayoutStyle::default()
                            .column()
                            .fill()
                            .min_size(px(0.0), px(0.0)),
                    )
                    .mount(ctx, body)
                    .viewport();

                let grid = ctx.mount_box(
                    scroll_vp,
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .padding(LogicalEdges::xy(px(0.0), sp.xxs))
                        .gap(px(0.0), sp.sm),
                    VisualStyle::default(),
                );

                for row_cards in page.events.chunks(GRID_COLUMNS) {
                    let grid_row = ctx.mount_box(
                        grid,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .flex_shrink(0.0)
                            .gap(sp.sm, px(0.0)),
                        VisualStyle::default(),
                    );
                    for card in row_cards {
                        self.mount_event_card(ctx, grid_row, card, data_tz, tr);
                    }
                    for _ in row_cards.len()..GRID_COLUMNS {
                        ctx.mount_box(
                            grid_row,
                            LayoutStyle::default()
                                .column()
                                .flex_grow(1.0)
                                .flex_basis(px(0.0)),
                            VisualStyle::default(),
                        );
                    }
                }
            }
        }
    }

    fn mount_event_card(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        card: &PredictionEventCard,
        data_tz: DataTimeZone,
        tr: &Translate,
    ) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let is_selected = self.selected_event.as_ref() == Some(&card.event);
        let card_visual = if is_selected {
            VisualStyle::default()
                .with_background(palette.accent_soft)
                .with_radius(ctx.theme.radius.base)
                .with_border(px(1.0), palette.accent_border)
        } else {
            ctx.theme.surface_visual(SurfaceRole::SectionCard)
        };

        let box_node = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .height(px(152.0))
                .padding(LogicalEdges::all(sp.md))
                .justify_between()
                .gap(px(0.0), sp.sm)
                .overflow_hidden(),
            card_visual,
        );
        ctx.set_cursor(box_node, Cursor::Pointer);
        ctx.set_focusable(box_node, FocusPolicy::TabStop);

        let ev_for_click = card.event.clone();
        let click_q = Rc::clone(&self.actions);
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let ev = ev_for_click.clone();
            let q = Rc::clone(&click_q);
            ctx.window.on_event(box_node, phase, move |dispatched, _| {
                if let RoutedEvent::Click {
                    button: PointerButton::Primary,
                    click_count,
                    ..
                } = dispatched.event
                {
                    if click_count >= 2 {
                        q.borrow_mut()
                            .push(PredictionAction::ConfirmCard(ev.clone()));
                    } else {
                        q.borrow_mut()
                            .push(PredictionAction::SelectCard(ev.clone()));
                    }
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }

        let top_group = ctx.mount_box(
            box_node,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xs)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let use_translations = tr.locale() != Locale::En;
        let display_title = if use_translations {
            self.translated_titles
                .get(&card.event)
                .cloned()
                .unwrap_or_else(|| card.title.clone())
        } else {
            card.title.clone()
        };
        let mut title_style = ctx.theme.text_style(
            TextRole::ControlLabel,
            if is_selected {
                palette.accent
            } else {
                palette.text_primary
            },
        );
        title_style.wrap = TextWrap::Word;
        title_style.overflow = TextOverflow::Ellipsis;
        title_style.max_lines = Some(2);
        ctx.mount_text_styled(
            top_group,
            display_title,
            title_style,
            LayoutStyle::default()
                .width_percent(1.0)
                .min_height(px(30.0)),
        );

        let meta_row = ctx.mount_box(
            top_group,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.sm, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        Badge::new(truncate_chars(&card.category.label, 14))
            .tone(if is_selected {
                BadgeTone::Accent
            } else {
                BadgeTone::Neutral
            })
            .mount(ctx, meta_row);

        if let Some(date_str) = format_end_date(card.end_time, data_tz) {
            ctx.mount_text(
                meta_row,
                date_str,
                TextRole::Meta,
                palette.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }

        let options_col = ctx.mount_box(
            box_node,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xs)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        for (opt_idx, opt) in card.options.iter().take(MAX_CARD_OPTIONS).enumerate() {
            let opt_label = if use_translations {
                self.translated_options
                    .get(&(card.event.clone(), opt_idx))
                    .cloned()
                    .unwrap_or_else(|| opt.label.clone())
            } else {
                opt.label.clone()
            };
            let (ratio, pct_text) = match opt.probability {
                Some(prob) => {
                    let frac = decimal_probability(prob);
                    let pct_int = (frac * 100.0).round().clamp(0.0, 100.0) as u8;
                    (frac as f32, format_smolstr!("{pct_int}%"))
                }
                None => (0.0, SmolStr::new_static("—")),
            };

            let opt_row = ctx.mount_box(
                options_col,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .gap(sp.sm, px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );

            let mut opt_style = ctx.theme.text_style(TextRole::Meta, palette.text_secondary);
            opt_style.wrap = TextWrap::NoWrap;
            opt_style.overflow = TextOverflow::Ellipsis;
            opt_style.max_lines = Some(1);
            ctx.mount_text_styled(
                opt_row,
                opt_label,
                opt_style,
                LayoutStyle::default().width(px(74.0)).flex_shrink(0.0),
            );

            let bar_wrap = ctx.mount_box(
                opt_row,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .min_width(px(20.0))
                    .align_center(),
                VisualStyle::default(),
            );
            RatioBar::new(ratio).height(px(4.0)).mount(ctx, bar_wrap);

            let mut pct_style = ctx
                .theme
                .text_style(TextRole::NumericCompact, palette.text_primary);
            pct_style.align = TextAlign::End;
            ctx.mount_text_styled(
                opt_row,
                pct_text,
                pct_style,
                LayoutStyle::default().width(px(30.0)).flex_shrink(0.0),
            );
        }

        if card.options.len() > MAX_CARD_OPTIONS {
            let extra = card.options.len() - MAX_CARD_OPTIONS;
            ctx.mount_text(
                options_col,
                i18n::t!(tr, "prediction_selector.more_options", count = extra),
                TextRole::Meta,
                palette.text_muted,
                LayoutStyle::default(),
            );
        }
    }

    fn mount_footer(&self, ctx: &mut UiContext<'_>, footer: NodeId, tr: &Translate) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let is_loading = self.is_loading();
        let is_loaded = self.active_venue_loaded;
        let has_prev = is_loaded && !self.cursor_stack.is_empty();
        let has_next = is_loaded
            && match &self.page_state {
                PageState::Ready(page) => page.next_cursor.is_some(),
                _ => false,
            };

        let pager = ctx.mount_box(
            footer,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );

        if is_loaded {
            let prev_q = Rc::clone(&self.actions);
            Button::new(tr.text("prediction_selector.previous"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .leading_icon(IconName::ChevronLeft)
                .disabled(!has_prev || is_loading)
                .mount_with(ctx, pager, move || {
                    prev_q.borrow_mut().push(PredictionAction::PrevPage);
                });

            let page_num = self.page_number();
            ctx.mount_text(
                pager,
                i18n::t!(tr, "prediction_selector.page", page = page_num),
                TextRole::Meta,
                palette.text_secondary,
                LayoutStyle::default(),
            );

            let next_q = Rc::clone(&self.actions);
            Button::new(tr.text("prediction_selector.next"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .trailing_icon(IconName::ChevronRight)
                .disabled(!has_next || is_loading)
                .mount_with(ctx, pager, move || {
                    next_q.borrow_mut().push(PredictionAction::NextPage);
                });
        }

        let right = ctx.mount_box(
            footer,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );

        let cancel_q = Rc::clone(&self.actions);
        Button::new(tr.text("common.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, right, move || {
                cancel_q.borrow_mut().push(PredictionAction::Cancel);
            });

        let ok_q = Rc::clone(&self.actions);
        Button::new(tr.text("common.confirm"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .disabled(!is_loaded || self.selected_event.is_none())
            .mount_with(ctx, right, move || {
                ok_q.borrow_mut().push(PredictionAction::Confirm);
            });
    }

    fn has_untranslated_content(&self) -> bool {
        let PageState::Ready(page) = &self.page_state else {
            return false;
        };
        if page.events.is_empty() {
            return false;
        }
        page.events.iter().any(|card| {
            let title_pending =
                !card.title.trim().is_empty() && !self.translated_titles.contains_key(&card.event);
            let opt_pending =
                card.options
                    .iter()
                    .take(MAX_CARD_OPTIONS)
                    .enumerate()
                    .any(|(idx, opt)| {
                        !opt.label.trim().is_empty()
                            && !self
                                .translated_options
                                .contains_key(&(card.event.clone(), idx))
                    });
            title_pending || opt_pending
        })
    }

    fn start_page_fetch(&mut self, services: &ShellServices) {
        self.cancel_fetch();
        let Some(venue) = self.active_venue.filter(|&v| {
            matches!(
                services.venue_directory.venue_state(v),
                VenueLoadState::Loaded
            )
        }) else {
            self.page_state = PageState::Idle;
            self.dirty = true;
            return;
        };

        self.fetch_generation = self.fetch_generation.wrapping_add(1).max(1);
        let generation = self.fetch_generation;
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        self.fetch_cancel = Some(cancel);
        self.page_state = PageState::Loading;
        self.dirty = true;

        let trimmed = self.search_query.trim();
        let query = PredictionEventsQuery {
            venue,
            category: self.active_category.clone(),
            search: (!trimmed.is_empty()).then(|| SmolStr::new(trimmed)),
            cursor: self.current_cursor.clone(),
            page_size: PAGE_SIZE,
        };

        let (tx, rx) = mpsc::unbounded_channel();
        self.fetch_rx = Some(rx);

        let market_data = Arc::clone(&services.market_data);
        services.runtime.spawn(async move {
            let req = timeout(FETCH_TIMEOUT, market_data.prediction_events(query));
            let outcome = tokio::select! {
                biased;
                () = task_cancel.cancelled() => return,
                res = req => res,
            };
            let result = match outcome {
                Ok(Ok(page)) => Ok(page),
                Ok(Err(err)) => Err(PredictionFetchError::Market(err)),
                Err(_) => Err(PredictionFetchError::Timeout {
                    seconds: FETCH_TIMEOUT.as_secs(),
                }),
            };
            let _ = tx.send(FetchMsg::Finished { generation, result });
        });
    }

    fn cancel_fetch(&mut self) {
        if let Some(cancel) = self.fetch_cancel.take() {
            cancel.cancel();
        }
        self.fetch_generation = self.fetch_generation.wrapping_add(1).max(1);
        self.fetch_rx = None;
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

fn second_row_layout(visible: bool, gap_x: ui::math::LogicalPx) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(gap_x, px(0.0))
    } else {
        LayoutStyle::default().display_none()
    }
}

fn snapshot_venue_states(
    venue_directory: &dyn market_model::ports::VenueDirectory,
) -> [(VenueLoadState, bool); VenueId::ALL.len()] {
    std::array::from_fn(|idx| {
        let venue = VenueId::ALL[idx];
        (
            venue_directory.venue_state(venue),
            venue_directory.needs_credentials(venue),
        )
    })
}

pub fn prediction_venues(capability: InstrumentCapabilitySpec) -> Vec<VenueId> {
    let supported = venues_supporting(CapabilityId::PredictionEvents);
    let mut venues = Vec::with_capacity(supported.len());
    for venue in [VenueId::Polymarket, VenueId::Hyperliquid] {
        if supported.contains(&venue) && capability.accepts_venue(venue) {
            venues.push(venue);
        }
    }
    for venue in supported {
        if !venues.contains(&venue) && capability.accepts_venue(venue) {
            venues.push(venue);
        }
    }
    venues
}

pub fn format_end_date(end_time: Option<UnixMillis>, tz: DataTimeZone) -> Option<SmolStr> {
    let ms = end_time?;
    let dt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms.as_i64()) * 1_000_000)
        .ok()?
        .to_offset(tz.utc_offset());
    Some(format_smolstr!(
        "{:04}-{:02}-{:02}",
        dt.year(),
        dt.month() as u8,
        dt.day()
    ))
}

fn decimal_probability(prob: Decimal) -> f64 {
    f64::try_from(prob).unwrap_or(0.0).clamp(0.0, 1.0)
}

fn build_chunk_translation_items(
    cards: &[PredictionEventCard],
    base_index: usize,
    existing_titles: &AHashMap<PredictionEventRef, SmolStr>,
    existing_options: &AHashMap<(PredictionEventRef, usize), SmolStr>,
) -> Vec<(SmolStr, String)> {
    let mut items = Vec::with_capacity(cards.len() * (1 + MAX_CARD_OPTIONS));
    for (offset, card) in cards.iter().enumerate() {
        let card_idx = base_index + offset;
        if !card.title.trim().is_empty() && !existing_titles.contains_key(&card.event) {
            items.push((format_smolstr!("t:{card_idx}"), card.title.to_string()));
        }
        for (opt_idx, opt) in card.options.iter().take(MAX_CARD_OPTIONS).enumerate() {
            if !opt.label.trim().is_empty()
                && !existing_options.contains_key(&(card.event.clone(), opt_idx))
            {
                items.push((
                    format_smolstr!("o:{card_idx}:{opt_idx}"),
                    opt.label.to_string(),
                ));
            }
        }
    }
    items
}

fn truncate_chars(text: &str, max_chars: usize) -> SmolStr {
    if max_chars == 0 {
        return SmolStr::new_static("");
    }
    if text.chars().count() <= max_chars {
        return SmolStr::new(text);
    }
    let keep = max_chars.saturating_sub(1);
    SmolStr::from_iter(text.chars().take(keep).chain(std::iter::once('…')))
}
