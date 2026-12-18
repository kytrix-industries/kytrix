use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use config::schema::NetworkSettings;
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    error::VenueLoadState,
    instrument::InstrumentKind,
    venue::{CapabilityId, VenueId},
};
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::{
    app::Window,
    event::KeyCode,
    interaction::PopupId,
    math::LogicalSize,
    theme::{Theme, ThemeConfig},
};
use widget::{
    descriptor::InstrumentKindFilter,
    services::{InstrumentPickedCallback, InstrumentPickerRequest, PickerHandle},
};

use crate::{
    app::services::ShellServices,
    selector::{
        prediction::PredictionSelector,
        trading::{TradingSelector, snapshot_venue_states},
        venue_connect::SelectorShellRequest,
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SelectorKind {
    Trading,
    Prediction,
}

enum ActiveSelector {
    Trading(Box<TradingSelector>),
    Prediction(Box<PredictionSelector>),
}

impl ActiveSelector {
    fn kind(&self) -> SelectorKind {
        match self {
            Self::Trading(_) => SelectorKind::Trading,
            Self::Prediction(_) => SelectorKind::Prediction,
        }
    }

    fn is_closed(&self) -> bool {
        match self {
            Self::Trading(sel) => sel.is_closed(),
            Self::Prediction(sel) => sel.is_closed(),
        }
    }

    fn is_dirty(&self) -> bool {
        match self {
            Self::Trading(sel) => sel.is_dirty(),
            Self::Prediction(sel) => sel.is_dirty(),
        }
    }

    fn mounted_overlay(&self) -> Option<PopupId> {
        match self {
            Self::Trading(sel) => sel.mounted_overlay(),
            Self::Prediction(sel) => sel.mounted_overlay(),
        }
    }

    fn drain_shell_requests(&mut self) -> Vec<SelectorShellRequest> {
        match self {
            Self::Trading(sel) => sel.drain_shell_requests(),
            Self::Prediction(sel) => sel.drain_shell_requests(),
        }
    }

    fn cancel(&mut self) {
        match self {
            Self::Trading(sel) => sel.cancel(),
            Self::Prediction(sel) => sel.cancel(),
        }
    }

    fn unmount_animated(&mut self, window: &mut Window, theme: &Theme) {
        match self {
            Self::Trading(sel) => sel.unmount_animated(window, theme),
            Self::Prediction(sel) => sel.unmount_animated(window, theme),
        }
    }
}

pub struct InstrumentSelectorModal {
    active: Option<ActiveSelector>,
    generation: u64,
    active_generation: Arc<AtomicU64>,
    pending_unmount: Vec<PopupId>,
    pending_shell_requests: Vec<SelectorShellRequest>,
    venue_states_rx: Option<watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>>,
    catalog_gen_rx: Option<watch::Receiver<u64>>,
    last_catalog_gen: u64,
    last_venue_states: [(VenueLoadState, bool); VenueId::ALL.len()],
    last_network: Option<NetworkSettings>,
    last_locale: Option<Locale>,
    last_theme_config: Option<ThemeConfig>,
    last_viewport: LogicalSize,
    last_ai_model_id: Option<SmolStr>,
}

impl Default for InstrumentSelectorModal {
    fn default() -> Self {
        Self::new()
    }
}

impl InstrumentSelectorModal {
    pub fn new() -> Self {
        Self {
            active: None,
            generation: 0,
            active_generation: Arc::new(AtomicU64::new(0)),
            pending_unmount: Vec::new(),
            pending_shell_requests: Vec::new(),
            venue_states_rx: None,
            catalog_gen_rx: None,
            last_catalog_gen: 0,
            last_venue_states: std::array::from_fn(|_| (VenueLoadState::Unloaded, false)),
            last_network: None,
            last_locale: None,
            last_theme_config: None,
            last_viewport: LogicalSize::ZERO,
            last_ai_model_id: None,
        }
    }

    pub fn open(
        &mut self,
        request: InstrumentPickerRequest,
        callback: InstrumentPickedCallback,
        services: &ShellServices,
        tr: &Translate,
    ) -> PickerHandle {
        self.close();
        self.generation = self.generation.wrapping_add(1).max(1);
        let my_gen = self.generation;
        self.active_generation.store(my_gen, Ordering::Release);

        self.venue_states_rx = Some(services.venue_directory.subscribe_states());
        self.catalog_gen_rx = Some(services.catalog.subscribe_generation());
        let venue_states = snapshot_venue_states(services.venue_directory.as_ref());
        let catalog = services.catalog.snapshot();
        let network = services.config.current().network.clone();
        self.last_catalog_gen = catalog.generation();
        self.last_venue_states = venue_states.clone();
        self.last_network = Some(network.clone());
        self.last_locale = Some(tr.locale());
        self.last_ai_model_id = services.ai_translator.loaded_model_id();

        let selector = match selector_kind_for(&request) {
            SelectorKind::Prediction => ActiveSelector::Prediction(Box::new(
                PredictionSelector::new(request, services, callback),
            )),
            SelectorKind::Trading => {
                ActiveSelector::Trading(Box::new(TradingSelector::new_with_states(
                    request,
                    catalog,
                    Arc::clone(&services.venue_directory),
                    venue_states,
                    network,
                    tr.clone(),
                    callback,
                )))
            }
        };
        self.active = Some(selector);

        let active_gen = Arc::clone(&self.active_generation);
        PickerHandle::new(move || {
            let _ = active_gen.compare_exchange(my_gen, 0, Ordering::AcqRel, Ordering::Acquire);
        })
    }

    pub fn is_open(&self) -> bool {
        self.active.as_ref().is_some_and(|sel| !sel.is_closed())
            && self.active_generation.load(Ordering::Acquire) == self.generation
            && self.generation != 0
    }

    pub fn kind(&self) -> Option<SelectorKind> {
        if !self.is_open() {
            return None;
        }
        self.active.as_ref().map(ActiveSelector::kind)
    }

    pub fn close(&mut self) {
        self.active_generation.store(0, Ordering::Release);
        self.venue_states_rx = None;
        self.catalog_gen_rx = None;
        if let Some(mut active) = self.active.take() {
            self.pending_shell_requests
                .extend(active.drain_shell_requests());
            active.cancel();
            if let Some(pid) = active.mounted_overlay() {
                self.pending_unmount.push(pid);
            }
        }
    }

    pub fn drain_shell_requests(&mut self) -> Vec<SelectorShellRequest> {
        if let Some(active) = self.active.as_mut() {
            self.pending_shell_requests
                .extend(active.drain_shell_requests());
        }
        std::mem::take(&mut self.pending_shell_requests)
    }

    pub fn handle_key(&mut self, code: KeyCode) -> bool {
        self.reconcile_closed();
        let handled = match self.active.as_mut() {
            Some(ActiveSelector::Trading(sel)) => sel.handle_key(code),
            Some(ActiveSelector::Prediction(sel)) => sel.handle_key(code),
            None => false,
        };
        if self.active.as_ref().is_some_and(ActiveSelector::is_closed) {
            self.close();
        }
        handled
    }

    pub fn tick(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        services: &ShellServices,
        tr: &Translate,
        dt_s: f64,
    ) {
        self.flush_pending_unmounts(window);
        self.reconcile_closed();
        self.flush_pending_unmounts(window);

        if self.active.is_none() {
            return;
        }

        let venue_states_changed = self
            .venue_states_rx
            .as_mut()
            .is_some_and(|rx| rx.has_changed().unwrap_or(false));
        if venue_states_changed && let Some(rx) = &mut self.venue_states_rx {
            let _ = rx.borrow_and_update();
        }

        let catalog_rx_changed = self
            .catalog_gen_rx
            .as_mut()
            .is_some_and(|rx| rx.has_changed().unwrap_or(false));
        if catalog_rx_changed && let Some(rx) = &mut self.catalog_gen_rx {
            let _ = rx.borrow_and_update();
        }

        let venue_states = snapshot_venue_states(services.venue_directory.as_ref());
        let catalog = services.catalog.snapshot();
        let catalog_gen = catalog.generation();
        let states_changed = venue_states != self.last_venue_states;
        let network = services.config.current().network.clone();
        let network_changed = self.last_network.as_ref() != Some(&network);

        let locale = tr.locale();
        let theme_cfg = theme.config;
        let viewport = window.viewport();
        let ai_model_id = services.ai_translator.loaded_model_id();

        let mut needs_rebuild = self.last_locale != Some(locale)
            || self.last_theme_config != Some(theme_cfg)
            || self.last_viewport != viewport
            || self.last_ai_model_id != ai_model_id;

        if catalog_gen != self.last_catalog_gen
            || catalog_rx_changed
            || venue_states_changed
            || states_changed
            || network_changed
        {
            self.last_catalog_gen = catalog_gen;
            self.last_venue_states = venue_states.clone();
            self.last_network = Some(network.clone());
            match self.active.as_mut() {
                Some(ActiveSelector::Trading(sel)) => {
                    sel.sync_venue_states_with_snapshot(catalog, venue_states, network);
                }
                Some(ActiveSelector::Prediction(sel)) => {
                    sel.sync_venue_states_with_snapshot(services, venue_states, network);
                }
                None => {}
            }
            needs_rebuild = true;
        }

        match self.active.as_mut() {
            Some(ActiveSelector::Trading(sel)) => {
                if sel.drain_ui_actions() {
                    needs_rebuild = true;
                }
                self.pending_shell_requests
                    .extend(sel.drain_shell_requests());
            }
            Some(ActiveSelector::Prediction(sel)) => {
                if sel.tick(services, tr, dt_s) {
                    needs_rebuild = true;
                }
                self.pending_shell_requests
                    .extend(sel.drain_shell_requests());
            }
            None => {}
        }

        if self.active.as_ref().is_some_and(ActiveSelector::is_closed) {
            if let Some(mut active) = self.active.take() {
                self.pending_shell_requests
                    .extend(active.drain_shell_requests());
                active.unmount_animated(window, theme);
            }
            self.venue_states_rx = None;
            self.catalog_gen_rx = None;
            self.active_generation.store(0, Ordering::Release);
            return;
        }

        if needs_rebuild || self.active.as_ref().is_some_and(ActiveSelector::is_dirty) {
            self.rebuild(window, theme, services, tr);
        }
    }

    pub fn rebuild(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        services: &ShellServices,
        tr: &Translate,
    ) {
        self.flush_pending_unmounts(window);
        self.reconcile_closed();
        self.flush_pending_unmounts(window);

        self.last_locale = Some(tr.locale());
        self.last_theme_config = Some(theme.config);
        self.last_viewport = window.viewport();
        self.last_ai_model_id = services.ai_translator.loaded_model_id();
        self.last_venue_states = snapshot_venue_states(services.venue_directory.as_ref());
        self.last_catalog_gen = services.catalog.snapshot().generation();
        self.last_network = Some(services.config.current().network.clone());

        match self.active.as_mut() {
            Some(ActiveSelector::Trading(sel)) => sel.rebuild(window, theme, tr),
            Some(ActiveSelector::Prediction(sel)) => sel.rebuild(window, theme, services, tr),
            None => {}
        }
    }

    pub fn trading(&self) -> Option<&TradingSelector> {
        if !self.is_open() {
            return None;
        }
        match self.active.as_ref() {
            Some(ActiveSelector::Trading(sel)) => Some(sel),
            _ => None,
        }
    }

    pub fn trading_mut(&mut self) -> Option<&mut TradingSelector> {
        self.reconcile_closed();
        match self.active.as_mut() {
            Some(ActiveSelector::Trading(sel)) => Some(sel),
            _ => None,
        }
    }

    pub fn prediction(&self) -> Option<&PredictionSelector> {
        if !self.is_open() {
            return None;
        }
        match self.active.as_ref() {
            Some(ActiveSelector::Prediction(sel)) => Some(sel),
            _ => None,
        }
    }

    pub fn prediction_mut(&mut self) -> Option<&mut PredictionSelector> {
        self.reconcile_closed();
        match self.active.as_mut() {
            Some(ActiveSelector::Prediction(sel)) => Some(sel),
            _ => None,
        }
    }

    fn reconcile_closed(&mut self) {
        if self.active.is_none() {
            return;
        }
        let handle_dropped = self.generation != 0
            && self.active_generation.load(Ordering::Acquire) != self.generation;
        let closed = self.active.as_ref().is_some_and(ActiveSelector::is_closed);
        if handle_dropped || closed {
            self.close();
        }
    }

    fn flush_pending_unmounts(&mut self, window: &mut Window) {
        for pid in self.pending_unmount.drain(..) {
            let _ = window.dismiss_overlay(pid);
        }
    }
}

pub fn selector_kind_for(request: &InstrumentPickerRequest) -> SelectorKind {
    if request.capability.required_capability == CapabilityId::PredictionEvents
        || request.capability.kind_filter == InstrumentKindFilter::Kind(InstrumentKind::Outcome)
    {
        SelectorKind::Prediction
    } else {
        SelectorKind::Trading
    }
}
