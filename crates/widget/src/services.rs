use std::{
    any::{Any, TypeId},
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use ahash::AHashMap;
use i18n::{language::codes::LanguageCode, translate::Translate};
use market_participants_model::market::selection::InstrumentSelection;
use parking_lot::RwLock;
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::runtime::Handle;
use ui_core::{
    platform::Dispatcher,
    reactive::{ReactiveRuntime, Signal},
};
use ui_kit::theme::{Theme, ThemeSignal};

use crate::{
    descriptor::InstrumentCapabilitySpec,
    identity::{PaneId, TabId},
};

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

pub struct NetworkConfigState {
    config: RwLock<Arc<app_config::network::Config>>,
    generation: AtomicU64,
}

impl Default for NetworkConfigState {
    fn default() -> Self {
        Self {
            config: RwLock::new(Arc::new(app_config::network::Config::default())),
            generation: AtomicU64::new(1),
        }
    }
}

impl NetworkConfigState {
    pub fn current(&self) -> Arc<app_config::network::Config> {
        Arc::clone(&self.config.read())
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn set(&self, config: Arc<app_config::network::Config>) {
        *self.config.write() = config;
        self.generation.fetch_add(1, Ordering::AcqRel);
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

    pub fn insert<T: Send + Sync + 'static>(&self, service: Arc<T>) {
        self.entries.write().insert(TypeId::of::<T>(), service);
    }

    pub fn get<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        let guard = self.entries.read();
        let entry = guard.get(&TypeId::of::<T>())?;
        Arc::clone(entry).downcast::<T>().ok()
    }

    pub fn contains<T: Send + Sync + 'static>(&self) -> bool {
        self.entries.read().contains_key(&TypeId::of::<T>())
    }

    pub fn remove<T: Send + Sync + 'static>(&self) -> bool {
        self.entries.write().remove(&TypeId::of::<T>()).is_some()
    }
}

#[derive(Clone)]
pub struct LanguageState {
    translate: Translate,
    signal: Signal<LanguageCode>,
}

impl LanguageState {
    pub fn new(reactive: &mut ReactiveRuntime, translate: Translate) -> Self {
        let initial = translate.language();
        let signal = reactive.create_signal(initial);
        Self { translate, signal }
    }

    pub fn current(&self) -> LanguageCode {
        self.translate.language()
    }

    pub fn translate(&self) -> &Translate {
        &self.translate
    }

    pub const fn signal(&self) -> Signal<LanguageCode> {
        self.signal
    }

    pub fn set_language(&self, reactive: &mut ReactiveRuntime, language: LanguageCode) -> bool {
        let changed_t = self.translate.set_language(language);
        let changed_s = reactive.write(self.signal, language);
        changed_t || changed_s
    }

    pub fn text(&self, key: &str) -> SmolStr {
        self.translate
            .try_translate(key)
            .unwrap_or_else(|| SmolStr::new(key))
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
pub type WidgetGalleryOpener = Rc<dyn Fn(PaneId) -> PickerHandle>;
pub type InstrumentLabelFormatter = Arc<dyn Fn(&InstrumentSelection) -> SmolStr + Send + Sync>;
pub type OpenUrlFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type SetClipboardFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct HostActions {
    pub open_url: OpenUrlFn,
    pub set_clipboard: SetClipboardFn,
    pub format_instrument: InstrumentLabelFormatter,
    pub open_instrument_picker: RefCell<Option<InstrumentPickerOpener>>,
    pub open_widget_gallery: RefCell<Option<WidgetGalleryOpener>>,
}

impl Default for HostActions {
    fn default() -> Self {
        Self {
            open_url: Arc::new(|_| {}),
            set_clipboard: Arc::new(|_| {}),
            format_instrument: Arc::new(default_format_instrument),
            open_instrument_picker: RefCell::new(None),
            open_widget_gallery: RefCell::new(None),
        }
    }
}

pub fn default_format_instrument(selection: &InstrumentSelection) -> SmolStr {
    let venue = selection.listing.route.venue.as_str();
    let scope = selection.listing.route.scope.as_str();
    let id = selection.listing.listing_id.as_str();
    let id_str: &str = id.as_ref();
    let tail = id_str
        .rsplit('/')
        .next()
        .unwrap_or(id_str)
        .chars()
        .take(6)
        .collect::<String>();
    smol_str::format_smolstr!("{venue}:{scope}#{tail}")
}

pub struct WidgetHost {
    pub runtime: Handle,
    pub dispatcher: Dispatcher,
    pub theme: ThemeSignal,
    pub language: LanguageState,
    pub time_zone: Signal<UtcOffset>,
    pub account: Arc<AccountState>,
    pub catalog: Arc<CatalogState>,
    pub network_config: Arc<NetworkConfigState>,
    pub services: Arc<ServiceMap>,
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
            network_config: Arc::new(NetworkConfigState::default()),
            services: Arc::new(ServiceMap::new()),
            actions: HostActions::default(),
        }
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

    pub fn service<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.services.get::<T>()
    }

    pub fn open_url(&self, url: &str) {
        (self.actions.open_url)(url);
    }

    pub fn set_clipboard(&self, text: &str) {
        (self.actions.set_clipboard)(text);
    }

    pub fn format_instrument(&self, selection: &InstrumentSelection) -> SmolStr {
        (self.actions.format_instrument)(selection)
    }

    pub fn set_instrument_formatter(
        &mut self,
        formatter: impl Fn(&InstrumentSelection) -> SmolStr + Send + Sync + 'static,
    ) {
        self.actions.format_instrument = Arc::new(formatter);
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

    pub fn set_widget_gallery(&self, opener: impl Fn(PaneId) -> PickerHandle + 'static) {
        *self.actions.open_widget_gallery.borrow_mut() = Some(Rc::new(opener));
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

    pub fn open_widget_gallery(&self, pane_id: PaneId) -> PickerHandle {
        let opener = self.actions.open_widget_gallery.borrow().clone();
        match opener {
            Some(f) => f(pane_id),
            None => PickerHandle::noop(),
        }
    }
}
