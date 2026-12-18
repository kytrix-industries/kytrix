use std::{any::Any, cell::RefCell, rc::Rc};

use ahash::AHashMap;
use market_model::{instrument::InstrumentSelection, venue::VenueMask};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{IgnoredAny, MapAccess, Visitor},
    ser::SerializeStruct,
};
use smol_str::SmolStr;
use ui::{
    app::Window,
    controls::menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
    kit::icon::IconName,
    math::{LogicalPoint, px},
    tree::NodeId,
};

use crate::{
    contract::{DetachMode, DetachProbe, DetachedItem, WidgetContext},
    descriptor::InstrumentCapabilitySpec,
    follow::{FollowMissingTabPolicy, FollowOutcome},
    identity::WidgetId,
    pane::chrome::venue_brand_icon,
    persistence::{TabId, VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion},
    services::{
        InstrumentPickerPurpose, InstrumentPickerRequest, PickerHandle, VenueHostRequest,
        WidgetHost,
    },
    status::{
        ACTION_CONFIGURE_CREDENTIALS, ACTION_OPEN_CONNECTION_CENTER, ACTION_SELECT_INSTRUMENT,
        WidgetStatusState, decode_connect_venue,
    },
    tab_strip::{PaneTabItem, PaneTabStrip, PaneTabStripConfig, TabInlineAction, TabStripEvent},
    warm_cache::WarmPayload,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DefaultTabConfig;

impl Serialize for DefaultTabConfig {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_struct("DefaultTabConfig", 0)?.end()
    }
}

impl<'de> Deserialize<'de> for DefaultTabConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EmptyMapVisitor;

        impl<'de> Visitor<'de> for EmptyMapVisitor {
            type Value = DefaultTabConfig;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("empty map or unit")
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(DefaultTabConfig)
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(DefaultTabConfig)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(DefaultTabConfig)
            }
        }

        deserializer.deserialize_any(EmptyMapVisitor)
    }
}

impl WidgetConfig for DefaultTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentTabEntry<C> {
    #[serde(rename = "id")]
    pub id: TabId,
    #[serde(rename = "selection", default)]
    pub selection: Option<InstrumentSelection>,
    #[serde(rename = "pinned", default)]
    pub pinned: bool,
    #[serde(rename = "config", default)]
    pub config: C,
}

impl<C: Default> InstrumentTabEntry<C> {
    pub fn empty() -> Self {
        Self {
            id: TabId::generate(),
            selection: None,
            pinned: true,
            config: C::default(),
        }
    }

    pub fn with_selection(selection: InstrumentSelection, pinned: bool) -> Self {
        Self {
            id: TabId::generate(),
            selection: Some(selection),
            pinned,
            config: C::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound(
    serialize = "C: Serialize",
    deserialize = "C: Deserialize<'de> + Default"
))]
pub struct InstrumentTabsConfig<C> {
    #[serde(rename = "tabs", default)]
    pub tabs: Vec<InstrumentTabEntry<C>>,
    #[serde(rename = "active_tab", default)]
    pub active_tab: usize,
}

impl<C> Default for InstrumentTabsConfig<C> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active_tab: 0,
        }
    }
}

impl<C: Default> InstrumentTabsConfig<C> {
    pub fn empty() -> Self {
        Self {
            tabs: vec![InstrumentTabEntry::empty()],
            active_tab: 0,
        }
    }

    pub fn single(selection: InstrumentSelection) -> Self {
        Self {
            tabs: vec![InstrumentTabEntry::with_selection(selection, true)],
            active_tab: 0,
        }
    }

    pub fn single_with_config(selection: Option<InstrumentSelection>, config: C) -> Self {
        Self {
            tabs: vec![InstrumentTabEntry {
                id: TabId::generate(),
                selection,
                pinned: true,
                config,
            }],
            active_tab: 0,
        }
    }

    pub fn from_tabs(tabs: Vec<InstrumentTabEntry<C>>, active_tab: usize) -> Self {
        Self { tabs, active_tab }
    }
}

impl<C: WidgetConfig> WidgetConfig for InstrumentTabsConfig<C> {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = C::SCHEMA_VERSION;
}

pub struct InstrumentTabsWarm<W> {
    pub by_tab: AHashMap<TabId, W>,
}

impl<W> Default for InstrumentTabsWarm<W> {
    fn default() -> Self {
        Self {
            by_tab: AHashMap::new(),
        }
    }
}

pub struct InstrumentTabSlot<C, W> {
    pub id: TabId,
    pub selection: Option<InstrumentSelection>,
    pub pinned: bool,
    pub config: C,
    pub warm: Option<W>,
    pub status: WidgetStatusState,
    pub has_content: bool,
}

impl<C: Default, W> InstrumentTabSlot<C, W> {
    pub fn empty() -> Self {
        Self {
            id: TabId::generate(),
            selection: None,
            pinned: true,
            config: C::default(),
            warm: None,
            status: WidgetStatusState::Ready,
            has_content: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct InstrumentTabsOptions {
    pub widget_id: WidgetId,
    pub capability: InstrumentCapabilitySpec,
    pub allow_duplicate_instruments: bool,
}

pub trait InstrumentTabBehavior {
    type TabConfig: WidgetConfig;
    type TabWarm: 'static;

    fn default_new_tab_config(&self, _ctx: &WidgetContext<'_>) -> Self::TabConfig {
        Self::TabConfig::default()
    }

    fn tab_label(
        &self,
        tab: &InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        host: &WidgetHost,
    ) -> SmolStr {
        match &tab.selection {
            Some(sel) => sel.listing.symbol.clone(),
            None => host.language.text("widget.tab.new"),
        }
    }

    fn accepts_instrument(
        &self,
        selection: &InstrumentSelection,
        capability: InstrumentCapabilitySpec,
        _ctx: &WidgetContext<'_>,
    ) -> bool {
        capability.accepts_venue(selection.listing.route.venue)
    }

    fn on_tab_selection_changed(
        &self,
        _previous: Option<&InstrumentSelection>,
        _next: &InstrumentSelection,
        _config: &mut Self::TabConfig,
        _ctx: &WidgetContext<'_>,
    ) {
    }

    fn sanitize_tab_config(
        &self,
        _selection: &InstrumentSelection,
        _config: &mut Self::TabConfig,
        _ctx: &WidgetContext<'_>,
    ) {
    }

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    );

    fn deactivate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    );

    fn poll_active(
        &mut self,
        _active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn take_tabs_dirty(&mut self) -> bool {
        false
    }

    fn retry_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.activate_tab(active_tab, ctx);
    }

    fn on_theme_or_locale(
        &mut self,
        _active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn unmount(&mut self, _ctx: &mut WidgetContext<'_>) {}
}

struct InstrumentDetachProbe {
    selection: Option<InstrumentSelection>,
}

struct MergedInstrumentTab<C, W> {
    id: TabId,
    selection: Option<InstrumentSelection>,
    config: C,
    warm: Option<W>,
}

#[derive(Clone, Debug)]
enum ContextMenuAction {
    PickInstrument(TabId),
    PinTab(TabId),
    CloseTab(TabId),
    CloseOtherTabs(TabId),
}

pub struct InstrumentTabs<C, W> {
    options: InstrumentTabsOptions,
    strip: PaneTabStrip,
    tabs: Vec<InstrumentTabSlot<C, W>>,
    active_tab: usize,
    missing_policy: FollowMissingTabPolicy,
    last_catalog_generation: u64,
    active_picker: Option<PickerHandle>,
    pending_pick: Rc<RefCell<Option<(TabId, InstrumentSelection)>>>,
    context_menu: Option<MenuHandle>,
    pending_menu_actions: Rc<RefCell<Vec<ContextMenuAction>>>,
    items_scratch: Vec<PaneTabItem>,
}

impl<C: WidgetConfig, W: 'static> InstrumentTabs<C, W> {
    pub fn mount<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        strip_parent: NodeId,
        config: InstrumentTabsConfig<C>,
        warm: Option<InstrumentTabsWarm<W>>,
        options: InstrumentTabsOptions,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> Self {
        let mut warm_by_tab = warm.map(|w| w.by_tab).unwrap_or_default();
        let mut tabs = if config.tabs.is_empty() {
            vec![InstrumentTabSlot {
                id: TabId::generate(),
                selection: None,
                pinned: true,
                config: body.default_new_tab_config(ctx),
                warm: None,
                status: WidgetStatusState::Ready,
                has_content: true,
            }]
        } else {
            config
                .tabs
                .into_iter()
                .map(|entry| {
                    let mut tab_cfg = entry.config;
                    if let Some(sel) = &entry.selection {
                        body.sanitize_tab_config(sel, &mut tab_cfg, ctx);
                    }
                    let tab_warm = warm_by_tab.remove(&entry.id);
                    InstrumentTabSlot {
                        id: entry.id,
                        selection: entry.selection,
                        pinned: entry.pinned,
                        config: tab_cfg,
                        warm: tab_warm,
                        status: WidgetStatusState::Ready,
                        has_content: true,
                    }
                })
                .collect()
        };
        let active_idx = config.active_tab.min(tabs.len().saturating_sub(1));
        body.activate_tab(&mut tabs[active_idx], ctx);
        let st = tabs[active_idx].status.clone();
        let has_content = tabs[active_idx].has_content;
        ctx.set_status(st, has_content);

        let strip_cfg = strip_config(ctx);
        let strip = PaneTabStrip::mount(
            &mut ctx.ui,
            strip_parent,
            ctx.pane_id.clone(),
            Rc::clone(&ctx.detach_sink),
            strip_cfg,
        );
        let mut this = Self {
            options,
            strip,
            tabs,
            active_tab: active_idx,
            missing_policy: ctx.missing_tab_policy,
            last_catalog_generation: ctx.host.catalog.generation(),
            active_picker: None,
            pending_pick: Rc::new(RefCell::new(None)),
            context_menu: None,
            pending_menu_actions: Rc::new(RefCell::new(Vec::new())),
            items_scratch: Vec::with_capacity(8),
        };
        this.sync_strip(body, ctx, false);
        let _ = body.take_tabs_dirty();
        this
    }

    pub const fn strip(&self) -> &PaneTabStrip {
        &self.strip
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    pub fn active_tab_id(&self) -> Option<TabId> {
        self.tabs.get(self.active_tab).map(|t| t.id.clone())
    }

    pub fn tab_ids(&self) -> Vec<TabId> {
        self.tabs.iter().map(|t| t.id.clone()).collect()
    }

    pub fn tabs(&self) -> &[InstrumentTabSlot<C, W>] {
        &self.tabs
    }

    pub fn active_tab(&self) -> Option<&InstrumentTabSlot<C, W>> {
        self.tabs.get(self.active_tab)
    }

    pub fn active_selection(&self) -> Option<InstrumentSelection> {
        self.tabs
            .get(self.active_tab)
            .and_then(|t| t.selection.clone())
    }

    pub fn selection_for_tab(&self, tab_id: &TabId) -> Option<InstrumentSelection> {
        self.tabs
            .iter()
            .find(|t| &t.id == tab_id)
            .and_then(|t| t.selection.clone())
    }

    pub fn tab_labels<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &self,
        body: &B,
        host: &WidgetHost,
    ) -> Vec<SmolStr> {
        self.tabs.iter().map(|t| body.tab_label(t, host)).collect()
    }

    pub fn context_menu_root(&self) -> Option<NodeId> {
        self.context_menu.map(|m| m.panel())
    }

    pub fn config(&self) -> InstrumentTabsConfig<C> {
        let tabs = self
            .tabs
            .iter()
            .map(|t| InstrumentTabEntry {
                id: t.id.clone(),
                selection: t.selection.clone(),
                pinned: t.pinned,
                config: t.config.clone(),
            })
            .collect();
        InstrumentTabsConfig {
            tabs,
            active_tab: self.active_tab,
        }
    }

    pub fn poll_async<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.drain_dismissed_popups(ctx.ui.window);
        self.drain_context_menu_actions(body, ctx);
        self.drain_strip_events(body, ctx);
        self.drain_pending_pick(body, ctx);

        if let Some(active) = self.tabs.get_mut(self.active_tab) {
            body.poll_active(active, ctx);
            let status = active.status.clone();
            let has_content = active.has_content;
            ctx.set_status(status, has_content);
        }

        let catalog_gen = ctx.host.catalog.generation();
        let catalog_changed = catalog_gen != self.last_catalog_generation;
        if catalog_changed {
            self.last_catalog_generation = catalog_gen;
        }
        if catalog_changed || body.take_tabs_dirty() {
            self.sync_strip(body, ctx, false);
        }
    }

    pub fn retry<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) {
        if let Some(active) = self.tabs.get_mut(self.active_tab) {
            body.retry_active(active, ctx);
            let status = active.status.clone();
            let has_content = active.has_content;
            ctx.set_status(status, has_content);
        }
        self.sync_strip(body, ctx, false);
    }

    pub fn on_surface_action<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        action_id: u16,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) {
        if action_id == ACTION_SELECT_INSTRUMENT {
            if let Some(tab_id) = self.active_tab_id() {
                self.open_picker_for_tab(tab_id, body, ctx);
            }
            return;
        }
        if let Some(venue) = decode_connect_venue(action_id) {
            ctx.request_venue_action(VenueHostRequest::Connect(venue));
            return;
        }
        if action_id == ACTION_CONFIGURE_CREDENTIALS {
            if let Some(sel) = self.active_selection() {
                ctx.request_venue_action(VenueHostRequest::ConfigureCredentials(
                    sel.listing.route.venue,
                ));
            }
            return;
        }
        if action_id == ACTION_OPEN_CONNECTION_CENTER {
            ctx.request_venue_action(VenueHostRequest::OpenConnectionCenter);
        }
    }

    pub fn referenced_venues(&self) -> VenueMask {
        let mut mask = VenueMask::EMPTY;
        for tab in &self.tabs {
            if let Some(sel) = &tab.selection {
                mask.insert(sel.listing.route.venue);
            }
        }
        mask
    }

    pub fn on_theme_or_locale<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.close_context_menu_immediate(ctx.ui.window);
        if let Some(active) = self.tabs.get_mut(self.active_tab) {
            body.on_theme_or_locale(active, ctx);
            let status = active.status.clone();
            let has_content = active.has_content;
            ctx.set_status(status, has_content);
        }
        self.sync_strip(body, ctx, true);
    }

    pub fn activate_tab_by_id<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        tab_id: &TabId,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        let Some(pos) = self.tabs.iter().position(|t| &t.id == tab_id) else {
            return false;
        };
        self.switch_to_index(pos, true, body, ctx);
        true
    }

    pub fn add_tab<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        selection: Option<InstrumentSelection>,
        pinned: bool,
        local_user: bool,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> TabId {
        if !self.options.allow_duplicate_instruments
            && let Some(sel) = &selection
            && let Some(existing_idx) = self
                .tabs
                .iter()
                .position(|t| t.selection.as_ref() == Some(sel))
        {
            if pinned {
                self.tabs[existing_idx].pinned = true;
            }
            self.switch_to_index(existing_idx, local_user, body, ctx);
            self.sync_strip(body, ctx, false);
            return self.tabs[existing_idx].id.clone();
        }
        if let Some(prev) = self.tabs.get_mut(self.active_tab) {
            body.deactivate_tab(prev, ctx);
        }
        let mut config = body.default_new_tab_config(ctx);
        if let Some(sel) = &selection {
            body.sanitize_tab_config(sel, &mut config, ctx);
        }
        let id = TabId::generate();
        self.tabs.push(InstrumentTabSlot {
            id: id.clone(),
            selection: selection.clone(),
            pinned,
            config,
            warm: None,
            status: WidgetStatusState::Ready,
            has_content: true,
        });
        let new_idx = self.tabs.len() - 1;
        self.active_tab = new_idx;
        body.activate_tab(&mut self.tabs[new_idx], ctx);
        self.sync_active_surface(ctx);
        self.sync_strip(body, ctx, false);
        ctx.mark_config_dirty();
        if local_user && let Some(sel) = selection {
            ctx.publish_follow(sel);
        }
        id
    }

    pub fn close_tab<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        tab_id: &TabId,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        let Some(pos) = self.tabs.iter().position(|t| &t.id == tab_id) else {
            return false;
        };
        if self.tabs.len() <= 1 {
            if self.tabs[0].selection.is_none() {
                return false;
            }
            body.deactivate_tab(&mut self.tabs[0], ctx);
            self.tabs[0].selection = None;
            self.tabs[0].pinned = true;
            self.tabs[0].config = body.default_new_tab_config(ctx);
            self.tabs[0].warm = None;
            body.activate_tab(&mut self.tabs[0], ctx);
            self.sync_active_surface(ctx);
            self.sync_strip(body, ctx, false);
            ctx.mark_config_dirty();
            return true;
        }
        let was_active = pos == self.active_tab;
        if was_active {
            body.deactivate_tab(&mut self.tabs[pos], ctx);
        }
        self.tabs.remove(pos);
        if was_active {
            let next_idx = pos.min(self.tabs.len() - 1);
            self.active_tab = next_idx;
            body.activate_tab(&mut self.tabs[next_idx], ctx);
            self.sync_active_surface(ctx);
            if let Some(sel) = self.tabs[next_idx].selection.clone() {
                ctx.publish_follow(sel);
            }
        } else if pos < self.active_tab {
            self.active_tab -= 1;
        }
        self.sync_strip(body, ctx, false);
        ctx.mark_config_dirty();
        true
    }

    pub fn close_other_tabs<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        keep_id: &TabId,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        let Some(keep_pos) = self.tabs.iter().position(|t| &t.id == keep_id) else {
            return false;
        };
        let keep_was_active = keep_pos == self.active_tab;
        if !keep_was_active && let Some(prev) = self.tabs.get_mut(self.active_tab) {
            body.deactivate_tab(prev, ctx);
        }
        self.tabs.retain(|t| &t.id == keep_id);
        self.active_tab = 0;
        if !keep_was_active && !self.tabs.is_empty() {
            body.activate_tab(&mut self.tabs[0], ctx);
            self.sync_active_surface(ctx);
            if let Some(sel) = self.tabs[0].selection.clone() {
                ctx.publish_follow(sel);
            }
        }
        self.sync_strip(body, ctx, false);
        ctx.mark_config_dirty();
        true
    }

    pub fn pin_tab<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        tab_id: &TabId,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|t| &t.id == tab_id) else {
            return false;
        };
        if tab.pinned {
            return false;
        }
        tab.pinned = true;
        self.sync_strip(body, ctx, false);
        ctx.mark_config_dirty();
        true
    }

    pub fn replace_tab_selection<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        tab_id: &TabId,
        selection: InstrumentSelection,
        local_user: bool,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        if !body.accepts_instrument(&selection, self.options.capability, ctx) {
            return false;
        }
        let Some(pos) = self.tabs.iter().position(|t| &t.id == tab_id) else {
            return false;
        };
        if !self.options.allow_duplicate_instruments
            && let Some(existing_idx) = self
                .tabs
                .iter()
                .position(|t| t.selection.as_ref() == Some(&selection))
            && existing_idx != pos
        {
            self.tabs[existing_idx].pinned = true;
            self.switch_to_index(existing_idx, local_user, body, ctx);
            self.sync_strip(body, ctx, false);
            return true;
        }
        let is_active = pos == self.active_tab;
        if is_active {
            body.deactivate_tab(&mut self.tabs[pos], ctx);
        }
        let previous = self.tabs[pos].selection.replace(selection.clone());
        self.tabs[pos].pinned = true;
        self.tabs[pos].warm = None;
        if previous.as_ref() != Some(&selection) {
            body.on_tab_selection_changed(
                previous.as_ref(),
                &selection,
                &mut self.tabs[pos].config,
                ctx,
            );
        }
        body.sanitize_tab_config(&selection, &mut self.tabs[pos].config, ctx);
        if is_active {
            body.activate_tab(&mut self.tabs[pos], ctx);
            self.sync_active_surface(ctx);
        }
        self.sync_strip(body, ctx, false);
        ctx.mark_config_dirty();
        if local_user && is_active {
            ctx.publish_follow(selection);
        }
        true
    }

    pub fn reorder_tab<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        from_index: usize,
        to_index: usize,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        if from_index >= self.tabs.len() || to_index >= self.tabs.len() || from_index == to_index {
            return false;
        }
        let active_id = self.tabs.get(self.active_tab).map(|t| t.id.clone());
        let item = self.tabs.remove(from_index);
        self.tabs.insert(to_index, item);
        if let Some(aid) = active_id
            && let Some(new_active) = self.tabs.iter().position(|t| t.id == aid)
        {
            self.active_tab = new_active;
        }
        self.sync_strip(body, ctx, false);
        ctx.mark_config_dirty();
        true
    }

    pub fn on_follow_instrument<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        selection: &InstrumentSelection,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        if !body.accepts_instrument(selection, self.options.capability, ctx) {
            return FollowOutcome::RejectedIncompatible;
        }
        if self
            .tabs
            .get(self.active_tab)
            .is_some_and(|t| t.selection.as_ref() == Some(selection))
        {
            return FollowOutcome::Accepted;
        }
        if let Some(existing_idx) = self
            .tabs
            .iter()
            .position(|t| t.selection.as_ref() == Some(selection))
        {
            self.switch_to_index(existing_idx, false, body, ctx);
            return FollowOutcome::Accepted;
        }
        if let Some(empty_idx) = self.tabs.iter().position(|t| t.selection.is_none()) {
            let is_active = empty_idx == self.active_tab;
            if is_active {
                body.deactivate_tab(&mut self.tabs[empty_idx], ctx);
            } else if let Some(prev) = self.tabs.get_mut(self.active_tab) {
                body.deactivate_tab(prev, ctx);
            }
            let previous = self.tabs[empty_idx].selection.replace(selection.clone());
            self.tabs[empty_idx].pinned =
                matches!(self.missing_policy, FollowMissingTabPolicy::AlwaysAppend);
            self.tabs[empty_idx].warm = None;
            if previous.as_ref() != Some(selection) {
                body.on_tab_selection_changed(
                    previous.as_ref(),
                    selection,
                    &mut self.tabs[empty_idx].config,
                    ctx,
                );
            }
            body.sanitize_tab_config(selection, &mut self.tabs[empty_idx].config, ctx);
            self.active_tab = empty_idx;
            body.activate_tab(&mut self.tabs[empty_idx], ctx);
            self.sync_active_surface(ctx);
            self.sync_strip(body, ctx, false);
            ctx.mark_config_dirty();
            return FollowOutcome::Accepted;
        }
        match self.missing_policy {
            FollowMissingTabPolicy::PreviewSlot => {
                if let Some(preview_idx) = self.tabs.iter().position(|t| !t.pinned) {
                    if let Some(prev) = self.tabs.get_mut(self.active_tab) {
                        body.deactivate_tab(prev, ctx);
                    }
                    let previous = self.tabs[preview_idx].selection.replace(selection.clone());
                    self.tabs[preview_idx].warm = None;
                    if previous.as_ref() != Some(selection) {
                        body.on_tab_selection_changed(
                            previous.as_ref(),
                            selection,
                            &mut self.tabs[preview_idx].config,
                            ctx,
                        );
                    }
                    body.sanitize_tab_config(selection, &mut self.tabs[preview_idx].config, ctx);
                    self.active_tab = preview_idx;
                    body.activate_tab(&mut self.tabs[preview_idx], ctx);
                    self.sync_active_surface(ctx);
                    self.sync_strip(body, ctx, false);
                    ctx.mark_config_dirty();
                } else {
                    self.add_tab(Some(selection.clone()), false, false, body, ctx);
                }
            }
            FollowMissingTabPolicy::AlwaysAppend => {
                self.add_tab(Some(selection.clone()), true, false, body, ctx);
            }
        }
        FollowOutcome::Accepted
    }

    pub fn peek_detach(&self, token: &str) -> Option<DetachProbe> {
        let tab = self.tabs.iter().find(|t| t.id.as_str() == token)?;
        Some(DetachProbe {
            widget_id: self.options.widget_id.clone(),
            payload: Box::new(InstrumentDetachProbe {
                selection: tab.selection.clone(),
            }),
        })
    }

    pub fn can_accept_merge<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &self,
        probe: &DetachProbe,
        body: &B,
        ctx: &WidgetContext<'_>,
    ) -> bool {
        if probe.widget_id != self.options.widget_id {
            return false;
        }
        let Some(info) = probe.payload.downcast_ref::<InstrumentDetachProbe>() else {
            return false;
        };
        match &info.selection {
            Some(sel) => body.accepts_instrument(sel, self.options.capability, ctx),
            None => true,
        }
    }

    pub fn detach_item<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        token: &str,
        mode: DetachMode,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<DetachedItem> {
        if matches!(mode, DetachMode::Split) && self.tabs.len() <= 1 {
            return None;
        }
        let pos = self.tabs.iter().position(|t| t.id.as_str() == token)?;
        self.close_context_menu_immediate(ctx.ui.window);
        let was_active = pos == self.active_tab;
        if was_active {
            body.deactivate_tab(&mut self.tabs[pos], ctx);
        }
        let removed = self.tabs.remove(pos);
        let source_now_empty = self.tabs.is_empty();
        if !source_now_empty {
            if was_active {
                let next_idx = pos.min(self.tabs.len() - 1);
                self.active_tab = next_idx;
                body.activate_tab(&mut self.tabs[next_idx], ctx);
                self.sync_active_surface(ctx);
            } else if pos < self.active_tab {
                self.active_tab -= 1;
            }
            self.sync_strip(body, ctx, false);
            ctx.mark_config_dirty();
        }
        match mode {
            DetachMode::Split => {
                let mut warm_map = AHashMap::new();
                if let Some(w) = removed.warm {
                    warm_map.insert(removed.id.clone(), w);
                }
                let pane_warm = (!warm_map.is_empty())
                    .then(|| Box::new(InstrumentTabsWarm { by_tab: warm_map }) as WarmPayload);
                let cfg = InstrumentTabsConfig {
                    tabs: vec![InstrumentTabEntry {
                        id: removed.id,
                        selection: removed.selection,
                        pinned: true,
                        config: removed.config,
                    }],
                    active_tab: 0,
                };
                let pane_config = VersionedWidgetConfig::encode(&cfg).ok();
                Some(DetachedItem {
                    widget_id: self.options.widget_id.clone(),
                    pane_config,
                    pane_warm,
                    merge_payload: None,
                    source_now_empty,
                })
            }
            DetachMode::Merge => Some(DetachedItem {
                widget_id: self.options.widget_id.clone(),
                pane_config: None,
                pane_warm: None,
                merge_payload: Some(Box::new(MergedInstrumentTab {
                    id: removed.id,
                    selection: removed.selection,
                    config: removed.config,
                    warm: removed.warm,
                })),
                source_now_empty,
            }),
        }
    }

    pub fn accept_merge<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        payload: Box<dyn Any>,
        drop_pos: LogicalPoint,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        let Ok(mut incoming) = payload.downcast::<MergedInstrumentTab<C, W>>() else {
            return false;
        };
        if let Some(sel) = &incoming.selection {
            if !body.accepts_instrument(sel, self.options.capability, ctx) {
                return false;
            }
            if !self.options.allow_duplicate_instruments
                && let Some(existing_idx) = self
                    .tabs
                    .iter()
                    .position(|t| t.selection.as_ref() == Some(sel))
            {
                self.tabs[existing_idx].pinned = true;
                self.switch_to_index(existing_idx, true, body, ctx);
                self.sync_strip(body, ctx, false);
                ctx.mark_config_dirty();
                return true;
            }
            body.sanitize_tab_config(sel, &mut incoming.config, ctx);
        }
        let insert_idx = self
            .strip
            .insertion_index_at(ctx.ui.window, drop_pos)
            .unwrap_or(self.tabs.len())
            .min(self.tabs.len());
        if let Some(prev) = self.tabs.get_mut(self.active_tab) {
            body.deactivate_tab(prev, ctx);
        }
        let id = if self.tabs.iter().any(|t| t.id == incoming.id) {
            TabId::generate()
        } else {
            incoming.id
        };
        let sel_clone = incoming.selection.clone();
        self.tabs.insert(
            insert_idx,
            InstrumentTabSlot {
                id,
                selection: incoming.selection,
                pinned: true,
                config: incoming.config,
                warm: incoming.warm,
                status: WidgetStatusState::Ready,
                has_content: true,
            },
        );
        self.active_tab = insert_idx;
        body.activate_tab(&mut self.tabs[insert_idx], ctx);
        self.sync_active_surface(ctx);
        self.sync_strip(body, ctx, false);
        ctx.mark_config_dirty();
        if let Some(sel) = sel_clone {
            ctx.publish_follow(sel);
        }
        true
    }

    pub fn dehydrate<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<InstrumentTabsWarm<W>> {
        if let Some(active) = self.tabs.get_mut(self.active_tab) {
            body.deactivate_tab(active, ctx);
        }
        let mut by_tab = AHashMap::with_capacity(self.tabs.len());
        for tab in &mut self.tabs {
            if let Some(warm) = tab.warm.take() {
                by_tab.insert(tab.id.clone(), warm);
            }
        }
        (!by_tab.is_empty()).then_some(InstrumentTabsWarm { by_tab })
    }

    pub fn unmount<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.active_picker.take();
        self.close_context_menu_immediate(ctx.ui.window);
        if let Some(active) = self.tabs.get_mut(self.active_tab) {
            body.deactivate_tab(active, ctx);
        }
        body.unmount(ctx);
        self.strip.unmount(ctx.ui.window);
    }

    pub fn sync_strip<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        body: &B,
        ctx: &mut WidgetContext<'_>,
        force_theme: bool,
    ) {
        let pick_tip = ctx.text("window.pane.select_instrument");
        self.items_scratch.clear();
        self.items_scratch.reserve(self.tabs.len());
        for (idx, tab) in self.tabs.iter().enumerate() {
            let active = idx == self.active_tab;
            let leading_icon = tab
                .selection
                .as_ref()
                .map(|sel| venue_brand_icon(sel.listing.route.venue));
            let inline_action = active.then(|| TabInlineAction {
                icon: IconName::Coins,
                tooltip: pick_tip.clone(),
            });
            self.items_scratch.push(PaneTabItem {
                id: tab.id.clone(),
                label: body.tab_label(tab, ctx.host),
                leading_icon,
                accented: !tab.pinned,
                show_dot: !tab.pinned,
                active,
                closable: self.is_tab_closable(tab),
                inline_action,
            });
        }
        let cfg = strip_config(ctx);
        self.strip
            .sync(&mut ctx.ui, &self.items_scratch, &cfg, force_theme);
    }

    fn is_tab_closable(&self, tab: &InstrumentTabSlot<C, W>) -> bool {
        self.tabs.len() > 1 || tab.selection.is_some()
    }

    fn sync_active_surface(&self, ctx: &mut WidgetContext<'_>) {
        if let Some(tab) = self.tabs.get(self.active_tab) {
            ctx.set_status(tab.status.clone(), tab.has_content);
        }
    }

    fn switch_to_index<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        index: usize,
        local_user: bool,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) {
        if index >= self.tabs.len() || index == self.active_tab {
            return;
        }
        let prev = self.active_tab;
        body.deactivate_tab(&mut self.tabs[prev], ctx);
        self.active_tab = index;
        body.activate_tab(&mut self.tabs[index], ctx);
        self.sync_active_surface(ctx);
        self.sync_strip(body, ctx, false);
        ctx.mark_config_dirty();
        if local_user && let Some(sel) = self.tabs[index].selection.clone() {
            ctx.publish_follow(sel);
        }
    }

    fn open_picker_for_tab<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        tab_id: TabId,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) {
        let current = self
            .selection_for_tab(&tab_id)
            .or_else(|| self.active_selection());
        let has_opener = ctx.host.actions.open_instrument_picker.borrow().is_some();
        if !has_opener {
            return;
        }
        let req = InstrumentPickerRequest {
            pane_id: ctx.pane_id.clone(),
            tab_id: Some(tab_id.clone()),
            current,
            capability: self.options.capability,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        };
        let pending = Rc::clone(&self.pending_pick);
        let dispatcher = ctx.host.dispatcher.clone();
        let handle = ctx.host.open_instrument_picker(
            req,
            Box::new(move |selection| {
                *pending.borrow_mut() = Some((tab_id, selection));
                dispatcher.wake();
            }),
        );
        self.active_picker = Some(handle);
        self.drain_pending_pick(body, ctx);
    }

    fn drain_pending_pick<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) {
        let picked = self.pending_pick.borrow_mut().take();
        if let Some((tab_id, selection)) = picked {
            let _ = self.replace_tab_selection(&tab_id, selection, true, body, ctx);
        }
    }

    fn drain_strip_events<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) {
        let events = self.strip.drain_events();
        for ev in events {
            match ev {
                TabStripEvent::Click(tab_id) => {
                    let is_active_unpinned = self
                        .tabs
                        .get(self.active_tab)
                        .is_some_and(|t| t.id == tab_id && !t.pinned);
                    if is_active_unpinned {
                        let _ = self.pin_tab(&tab_id, body, ctx);
                    } else {
                        let _ = self.activate_tab_by_id(&tab_id, body, ctx);
                    }
                }
                TabStripEvent::Close(tab_id) => {
                    let _ = self.close_tab(&tab_id, body, ctx);
                }
                TabStripEvent::InlineAction(tab_id) => {
                    self.open_picker_for_tab(tab_id, body, ctx);
                }
                TabStripEvent::AddClicked => {
                    let _ = self.add_tab(None, true, true, body, ctx);
                }
                TabStripEvent::ContextMenu {
                    tab_id,
                    anchor_rect,
                    pointer_pos,
                } => {
                    self.open_tab_context_menu(tab_id, anchor_rect, pointer_pos, ctx);
                }
                TabStripEvent::Reorder {
                    from_index,
                    to_index,
                    ..
                } => {
                    let _ = self.reorder_tab(from_index, to_index, body, ctx);
                }
            }
        }
    }

    fn drain_dismissed_popups(&mut self, window: &Window) {
        if let Some(menu) = self.context_menu
            && (!window.is_alive(menu.panel()) || !window.has_open_popups())
        {
            self.context_menu = None;
        }
    }

    fn drain_context_menu_actions<B: InstrumentTabBehavior<TabConfig = C, TabWarm = W>>(
        &mut self,
        body: &mut B,
        ctx: &mut WidgetContext<'_>,
    ) {
        let actions = std::mem::take(&mut *self.pending_menu_actions.borrow_mut());
        if actions.is_empty() {
            return;
        }
        self.close_context_menu_immediate(ctx.ui.window);
        for action in actions {
            match action {
                ContextMenuAction::PickInstrument(tab_id) => {
                    self.open_picker_for_tab(tab_id, body, ctx);
                }
                ContextMenuAction::PinTab(tab_id) => {
                    let _ = self.pin_tab(&tab_id, body, ctx);
                }
                ContextMenuAction::CloseTab(tab_id) => {
                    let _ = self.close_tab(&tab_id, body, ctx);
                }
                ContextMenuAction::CloseOtherTabs(tab_id) => {
                    let _ = self.close_other_tabs(&tab_id, body, ctx);
                }
            }
        }
    }

    fn close_context_menu_immediate(&mut self, window: &mut Window) {
        if let Some(menu) = self.context_menu.take() {
            let _ = window.close_overlay_immediately(menu.id());
        }
    }

    fn open_tab_context_menu(
        &mut self,
        tab_id: TabId,
        _anchor_rect: ui::math::LogicalRect,
        pointer_pos: LogicalPoint,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.close_context_menu_immediate(ctx.ui.window);
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let is_unpinned = !tab.pinned;
        let can_close = self.is_tab_closable(tab);
        let has_multiple = self.tabs.len() > 1;

        let mut entries = Vec::with_capacity(4);
        entries.push(MenuEntry::Item(
            MenuItem::new("pick", ctx.text("window.pane.select_instrument")).icon(IconName::Coins),
        ));
        if is_unpinned {
            entries.push(MenuEntry::Item(
                MenuItem::new("pin", ctx.text("window.pane.pin_tab")).icon(IconName::Pin),
            ));
        }
        if can_close {
            entries.push(MenuEntry::Item(
                MenuItem::new("close", ctx.text("window.pane.close_tab")).icon(IconName::Close),
            ));
        }
        if has_multiple {
            entries.push(MenuEntry::Item(
                MenuItem::new("close_other", ctx.text("window.pane.close_other_tabs"))
                    .icon(IconName::XCircle),
            ));
        }

        let queue = Rc::clone(&self.pending_menu_actions);
        let tid = tab_id;
        let handle = ContextMenu::new(entries).min_width(px(164.0)).open_at(
            &mut ctx.ui,
            pointer_pos,
            move |id| {
                let action = match id.as_str() {
                    "pick" => Some(ContextMenuAction::PickInstrument(tid.clone())),
                    "pin" => Some(ContextMenuAction::PinTab(tid.clone())),
                    "close" => Some(ContextMenuAction::CloseTab(tid.clone())),
                    "close_other" => Some(ContextMenuAction::CloseOtherTabs(tid.clone())),
                    _ => None,
                };
                if let Some(act) = action {
                    queue.borrow_mut().push(act);
                }
            },
        );
        self.context_menu = Some(handle);
    }
}

fn strip_config(ctx: &WidgetContext<'_>) -> PaneTabStripConfig {
    PaneTabStripConfig {
        show_add_button: true,
        add_button_disabled: false,
        add_button_tooltip: ctx.text("window.pane.add_tab"),
        allow_reorder: true,
        allow_detach: true,
        allow_single_detach: true,
    }
}
