use std::{
    any::{Any, TypeId},
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use ahash::AHashMap;
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    error::VenueLoadState,
    instrument::InstrumentSelection,
    ports::VenueDirectory,
    venue::{VenueId, venue_requires_credentials},
};
use parking_lot::RwLock;
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::runtime::Handle;
use ui::{
    reactive::{ReactiveRuntime, Signal},
    runtime::types::Dispatcher,
    theme::{Theme, ThemeSignal},
};

use crate::{
    descriptor::InstrumentCapabilitySpec,
    identity::WidgetId,
    persistence::{PaneId, TabId, VersionedWidgetConfig, WidgetConfig},
};

#[derive(Default)]
pub struct WidgetDefaultsStore {
    entries: RwLock<BTreeMap<SmolStr, VersionedWidgetConfig>>,
}

impl WidgetDefaultsStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_from(&self, map: BTreeMap<SmolStr, VersionedWidgetConfig>) {
        *self.entries.write() = map;
    }

    pub fn snapshot(&self) -> BTreeMap<SmolStr, VersionedWidgetConfig> {
        self.entries.read().clone()
    }

    pub fn get<C: WidgetConfig>(&self, widget_id: &WidgetId) -> Option<C> {
        self.entries
            .read()
            .get(widget_id.as_str())
            .and_then(VersionedWidgetConfig::decode::<C>)
    }

    pub fn set<C: WidgetConfig>(&self, widget_id: &WidgetId, config: &C) {
        if let Ok(encoded) = VersionedWidgetConfig::encode(config) {
            self.entries
                .write()
                .insert(SmolStr::new(widget_id.as_str()), encoded);
        }
    }
}

#[derive(Default)]
pub struct AccountState {
    account_id: RwLock<Option<SmolStr>>,
    generation: AtomicU64,
}

impl AccountState {
    pub fn new(account_id: Option<SmolStr>) -> Self {
        Self {
            account_id: RwLock::new(account_id),
            generation: AtomicU64::new(1),
        }
    }

    pub fn current(&self) -> Option<SmolStr> {
        self.account_id.read().clone()
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn set(&self, account_id: Option<SmolStr>) -> bool {
        let mut guard = self.account_id.write();
        if *guard == account_id {
            return false;
        }
        *guard = account_id;
        self.generation.fetch_add(1, Ordering::AcqRel);
        true
    }
}

#[derive(Default)]
pub struct CatalogState {
    generation: AtomicU64,
}

impl CatalogState {
    pub fn new() -> Self {
        Self {
            generation: AtomicU64::new(1),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn bump(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }
}

#[derive(Default)]
pub struct ServiceMap {
    entries: RwLock<AHashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl ServiceMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert<T: ?Sized + Send + Sync + 'static>(&self, service: Arc<T>) {
        self.entries
            .write()
            .insert(TypeId::of::<Arc<T>>(), Arc::new(service));
    }

    pub fn get<T: ?Sized + Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        let guard = self.entries.read();
        let entry = guard.get(&TypeId::of::<Arc<T>>())?;
        entry.downcast_ref::<Arc<T>>().map(Arc::clone)
    }

    pub fn contains<T: ?Sized + Send + Sync + 'static>(&self) -> bool {
        self.entries.read().contains_key(&TypeId::of::<Arc<T>>())
    }

    pub fn remove<T: ?Sized + Send + Sync + 'static>(&self) -> bool {
        self.entries
            .write()
            .remove(&TypeId::of::<Arc<T>>())
            .is_some()
    }
}

#[derive(Clone)]
pub struct LanguageState {
    translate: Translate,
    signal: Signal<Locale>,
}

impl LanguageState {
    pub fn new(reactive: &mut ReactiveRuntime, translate: Translate) -> Self {
        let initial = translate.locale();
        let signal = reactive.create_signal(initial);
        Self { translate, signal }
    }

    pub fn current(&self) -> Locale {
        self.translate.locale()
    }

    pub fn translate(&self) -> &Translate {
        &self.translate
    }

    pub const fn signal(&self) -> Signal<Locale> {
        self.signal
    }

    pub fn set_language(&self, reactive: &mut ReactiveRuntime, locale: Locale) -> bool {
        let changed_t = self.translate.set_locale(locale);
        let changed_s = reactive.write(self.signal, locale);
        changed_t || changed_s
    }

    pub fn text(&self, key: &str) -> SmolStr {
        self.translate.text(key)
    }
}

pub struct PickerHandle {
    on_close: Option<Box<dyn FnOnce()>>,
}

impl PickerHandle {
    pub fn new(on_close: impl FnOnce() + 'static) -> Self {
        Self {
            on_close: Some(Box::new(on_close)),
        }
    }

    pub fn noop() -> Self {
        Self { on_close: None }
    }

    pub fn close(mut self) {
        if let Some(close) = self.on_close.take() {
            close();
        }
    }
}

impl Drop for PickerHandle {
    fn drop(&mut self) {
        if let Some(close) = self.on_close.take() {
            close();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstrumentPickerPurpose {
    AddTab,
    ReplaceTab,
}

#[derive(Clone, Debug)]
pub struct InstrumentPickerRequest {
    pub pane_id: PaneId,
    pub tab_id: Option<TabId>,
    pub current: Option<InstrumentSelection>,
    pub capability: InstrumentCapabilitySpec,
    pub purpose: InstrumentPickerPurpose,
}

pub type InstrumentPickedCallback = Box<dyn FnOnce(InstrumentSelection) + 'static>;
pub type InstrumentPickerOpener =
    Rc<dyn Fn(InstrumentPickerRequest, InstrumentPickedCallback) -> PickerHandle>;
pub type OpenUrlFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type SetClipboardFn = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VenueHostRequest {
    Connect(VenueId),
    ConfigureCredentials(VenueId),
    OpenConnectionCenter,
}

pub type VenueActionRequester = Rc<dyn Fn(VenueHostRequest)>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct VenueEntry {
    load_state: VenueLoadState,
    needs_credentials: bool,
}

pub struct VenueStateTracker {
    generation: AtomicU64,
    entries: RwLock<[VenueEntry; VenueId::ALL.len()]>,
}

impl Default for VenueStateTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl VenueStateTracker {
    pub fn new() -> Self {
        let entries = std::array::from_fn(|idx| {
            let venue = VenueId::ALL[idx];
            VenueEntry {
                load_state: VenueLoadState::Unloaded,
                needs_credentials: venue_requires_credentials(venue),
            }
        });
        Self {
            generation: AtomicU64::new(1),
            entries: RwLock::new(entries),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn venue_state(&self, venue: VenueId) -> VenueLoadState {
        self.entries.read()[venue as usize].load_state.clone()
    }

    pub fn needs_credentials(&self, venue: VenueId) -> bool {
        self.entries.read()[venue as usize].needs_credentials
    }

    pub fn is_loaded(&self, venue: VenueId) -> bool {
        matches!(
            self.entries.read()[venue as usize].load_state,
            VenueLoadState::Loaded
        )
    }

    pub fn set_venue_state(&self, venue: VenueId, state: VenueLoadState) -> bool {
        let mut guard = self.entries.write();
        let entry = &mut guard[venue as usize];
        if entry.load_state == state {
            return false;
        }
        entry.load_state = state;
        drop(guard);
        self.generation.fetch_add(1, Ordering::AcqRel);
        true
    }

    pub fn set_needs_credentials(&self, venue: VenueId, needs: bool) -> bool {
        let mut guard = self.entries.write();
        let entry = &mut guard[venue as usize];
        if entry.needs_credentials == needs {
            return false;
        }
        entry.needs_credentials = needs;
        drop(guard);
        self.generation.fetch_add(1, Ordering::AcqRel);
        true
    }

    pub fn sync_from_snapshot(
        &self,
        states: &[(VenueId, VenueLoadState)],
        needs_creds: impl Fn(VenueId) -> bool,
    ) -> bool {
        let mut guard = self.entries.write();
        let mut changed = false;
        for (venue, state) in states {
            let entry = &mut guard[*venue as usize];
            if entry.load_state != *state {
                entry.load_state = state.clone();
                changed = true;
            }
        }
        for venue in VenueId::ALL {
            let needs = needs_creds(venue);
            let entry = &mut guard[venue as usize];
            if entry.needs_credentials != needs {
                entry.needs_credentials = needs;
                changed = true;
            }
        }
        drop(guard);
        if changed {
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    pub fn sync_from_directory(&self, directory: &dyn VenueDirectory) -> bool {
        let mut guard = self.entries.write();
        let mut changed = false;
        for venue in VenueId::ALL {
            let state = directory.venue_state(venue);
            let needs = directory.needs_credentials(venue);
            let entry = &mut guard[venue as usize];
            if entry.load_state != state {
                entry.load_state = state;
                changed = true;
            }
            if entry.needs_credentials != needs {
                entry.needs_credentials = needs;
                changed = true;
            }
        }
        drop(guard);
        if changed {
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    pub fn bump(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }
}

pub struct HostActions {
    pub open_url: OpenUrlFn,
    pub set_clipboard: SetClipboardFn,
    pub open_instrument_picker: RefCell<Option<InstrumentPickerOpener>>,
    pub request_venue_action: RefCell<Option<VenueActionRequester>>,
}

impl Default for HostActions {
    fn default() -> Self {
        Self {
            open_url: Arc::new(|_| {}),
            set_clipboard: Arc::new(|_| {}),
            open_instrument_picker: RefCell::new(None),
            request_venue_action: RefCell::new(None),
        }
    }
}

pub struct WidgetHost {
    pub runtime: Handle,
    pub dispatcher: Dispatcher,
    pub theme: ThemeSignal,
    pub language: LanguageState,
    pub time_zone: Signal<UtcOffset>,
    pub account: Arc<AccountState>,
    pub catalog: Arc<CatalogState>,
    pub venue_states: Arc<VenueStateTracker>,
    pub services: Arc<ServiceMap>,
    pub widget_defaults: Arc<WidgetDefaultsStore>,
    pub actions: HostActions,
}

impl WidgetHost {
    pub fn new(
        reactive: &mut ReactiveRuntime,
        runtime: Handle,
        dispatcher: Dispatcher,
        theme: ThemeSignal,
        translate: Translate,
    ) -> Self {
        let language = LanguageState::new(reactive, translate);
        let time_zone = reactive.create_signal(UtcOffset::UTC);
        Self {
            runtime,
            dispatcher,
            theme,
            language,
            time_zone,
            account: Arc::new(AccountState::default()),
            catalog: Arc::new(CatalogState::new()),
            venue_states: Arc::new(VenueStateTracker::new()),
            services: Arc::new(ServiceMap::new()),
            widget_defaults: Arc::new(WidgetDefaultsStore::new()),
            actions: HostActions::default(),
        }
    }

    pub fn default_widget_config<C: WidgetConfig>(&self, widget_id: &WidgetId) -> C {
        self.widget_defaults.get::<C>(widget_id).unwrap_or_default()
    }

    pub fn save_default_widget_config<C: WidgetConfig>(&self, widget_id: &WidgetId, config: &C) {
        self.widget_defaults.set(widget_id, config);
    }

    pub fn current_theme(&self, reactive: &ReactiveRuntime) -> Arc<Theme> {
        self.theme.get_untracked(reactive)
    }

    pub fn current_time_zone(&self, reactive: &ReactiveRuntime) -> UtcOffset {
        reactive
            .read_untracked(self.time_zone)
            .copied()
            .unwrap_or(UtcOffset::UTC)
    }

    pub fn set_time_zone(&self, reactive: &mut ReactiveRuntime, offset: UtcOffset) -> bool {
        reactive.write(self.time_zone, offset)
    }

    pub fn service<T: ?Sized + Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.services.get::<T>()
    }

    pub fn open_url(&self, url: &str) {
        (self.actions.open_url)(url);
    }

    pub fn set_clipboard(&self, text: &str) {
        (self.actions.set_clipboard)(text);
    }

    pub fn set_open_url(&mut self, handler: impl Fn(&str) + Send + Sync + 'static) {
        self.actions.open_url = Arc::new(handler);
    }

    pub fn set_clipboard_handler(&mut self, handler: impl Fn(&str) + Send + Sync + 'static) {
        self.actions.set_clipboard = Arc::new(handler);
    }

    pub fn set_instrument_picker(
        &self,
        opener: impl Fn(InstrumentPickerRequest, InstrumentPickedCallback) -> PickerHandle + 'static,
    ) {
        *self.actions.open_instrument_picker.borrow_mut() = Some(Rc::new(opener));
    }

    pub fn open_instrument_picker(
        &self,
        request: InstrumentPickerRequest,
        on_picked: InstrumentPickedCallback,
    ) -> PickerHandle {
        let opener = self.actions.open_instrument_picker.borrow().clone();
        match opener {
            Some(f) => f(request, on_picked),
            None => PickerHandle::noop(),
        }
    }

    pub fn set_venue_action_handler(&self, handler: impl Fn(VenueHostRequest) + 'static) {
        *self.actions.request_venue_action.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn request_venue_action(&self, request: VenueHostRequest) {
        let requester = self.actions.request_venue_action.borrow().clone();
        if let Some(f) = requester {
            f(request);
        }
    }

    pub fn venue_state(&self, venue: VenueId) -> VenueLoadState {
        self.venue_states.venue_state(venue)
    }

    pub fn needs_credentials(&self, venue: VenueId) -> bool {
        self.venue_states.needs_credentials(venue)
    }

    pub fn venue_tracker_generation(&self) -> u64 {
        self.venue_states.generation()
    }
}
