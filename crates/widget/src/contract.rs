use std::any::Any;

use market_model::InstrumentSelection;
use smol_str::SmolStr;
use ui::{
    kit::context::UiContext,
    reactive::{ReactiveRuntime, ScopeId},
    tree::NodeId,
};

use crate::{
    descriptor::WidgetDescriptor,
    follow::{FollowMissingTabPolicy, FollowOutcome},
    identity::{PaneId, TabId, WidgetId, WidgetInstanceId},
    persistence::{InstrumentTabSpec, PaneContentSpec, VersionedWidgetConfig, WidgetConfig},
    services::WidgetHost,
    status::{WidgetStatusState, WidgetSurface},
    warm_cache::WarmPayload,
};

#[derive(Default, Debug)]
pub struct WidgetOutbox {
    pub config_dirty: bool,
    pub tabs_dirty: bool,
    pub publish_follow: Option<InstrumentSelection>,
    pub request_retry: bool,
    pub request_pick_active_tab: bool,
}

impl WidgetOutbox {
    pub fn take(&mut self) -> Self {
        std::mem::take(self)
    }

    pub fn merge(&mut self, other: Self) {
        self.config_dirty |= other.config_dirty;
        self.tabs_dirty |= other.tabs_dirty;
        if other.publish_follow.is_some() {
            self.publish_follow = other.publish_follow;
        }
        self.request_retry |= other.request_retry;
        self.request_pick_active_tab |= other.request_pick_active_tab;
    }
}

pub struct WidgetContext<'a> {
    pub ui: UiContext<'a>,
    pub reactive: &'a mut ReactiveRuntime,
    pub host: &'a WidgetHost,
    pub scope: ScopeId,
    pub pane_id: PaneId,
    pub instance_id: WidgetInstanceId,
    pub surface: &'a mut WidgetSurface,
    pub outbox: &'a mut WidgetOutbox,
}

impl<'a> WidgetContext<'a> {
    pub fn set_status(&mut self, state: WidgetStatusState, has_content: bool) {
        self.surface
            .update(&mut self.ui, &self.host.language, state, has_content);
    }

    pub fn mark_config_dirty(&mut self) {
        self.outbox.config_dirty = true;
    }

    pub fn mark_tabs_dirty(&mut self) {
        self.outbox.tabs_dirty = true;
    }

    pub fn publish_follow(&mut self, selection: InstrumentSelection) {
        self.outbox.publish_follow = Some(selection);
    }

    pub fn request_instrument_picker(&mut self) {
        self.outbox.request_pick_active_tab = true;
    }

    pub fn default_widget_config<C: WidgetConfig>(&self, widget_id: &WidgetId) -> C {
        self.host.default_widget_config::<C>(widget_id)
    }

    pub fn save_default_widget_config<C: WidgetConfig>(
        &mut self,
        widget_id: &WidgetId,
        config: &C,
    ) {
        self.host.save_default_widget_config(widget_id, config);
        self.outbox.config_dirty = true;
    }

    pub fn text(&self, key: &str) -> SmolStr {
        self.host.language.text(key)
    }
}

pub struct WidgetInit<C, W> {
    pub body_slot: NodeId,
    pub toolbar_slot: NodeId,
    pub config: C,
    pub warm: Option<W>,
}

pub trait Widget: Sized + 'static {
    type Config: WidgetConfig;
    type Warm: 'static;

    const DESCRIPTOR: WidgetDescriptor;

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self;

    fn poll_async(&mut self, _ctx: &mut WidgetContext<'_>) {}

    fn retry(&mut self, _ctx: &mut WidgetContext<'_>) {}

    fn on_theme_or_locale(&mut self, _ctx: &mut WidgetContext<'_>) {}

    fn on_follow_instrument(
        &mut self,
        _selection: &InstrumentSelection,
        _ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        FollowOutcome::Ignored
    }

    fn config(&self) -> Self::Config;

    fn dehydrate(&mut self) -> Option<Self::Warm> {
        None
    }

    fn unmount(&mut self, _ctx: &mut WidgetContext<'_>) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabHeaderItem {
    pub id: TabId,
    pub label: SmolStr,
    pub selection: Option<InstrumentSelection>,
    pub pinned: bool,
    pub active: bool,
}

pub struct TabSlot<C, W> {
    pub id: TabId,
    pub selection: Option<InstrumentSelection>,
    pub pinned: bool,
    pub config: C,
    pub warm: Option<W>,
    pub status: WidgetStatusState,
    pub has_content: bool,
}

impl<C: Default, W> TabSlot<C, W> {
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

pub struct ExtractedTab {
    pub widget_id: WidgetId,
    pub spec: InstrumentTabSpec,
    pub warm: Option<WarmPayload>,
}

pub trait InstrumentTabWidget: Sized + 'static {
    type TabConfig: WidgetConfig;
    type TabWarm: 'static;

    const DESCRIPTOR: WidgetDescriptor;
    const ALLOW_DUPLICATE_INSTRUMENTS: bool = false;

    fn mount_view(body_slot: NodeId, toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self;

    fn default_new_tab_config(&self, _ctx: &WidgetContext<'_>) -> Self::TabConfig {
        Self::TabConfig::default()
    }

    fn tab_label(
        &self,
        tab: &TabSlot<Self::TabConfig, Self::TabWarm>,
        host: &WidgetHost,
    ) -> SmolStr {
        match &tab.selection {
            Some(sel) => host.format_instrument(sel),
            None => host.language.text("widget.tab.new"),
        }
    }

    fn accepts_instrument(&self, selection: &InstrumentSelection, ctx: &WidgetContext<'_>) -> bool {
        let Some(spec) = Self::DESCRIPTOR.instrument_role.capability_spec() else {
            return false;
        };
        spec.accepts_venue(selection.listing.route.venue) && {
            let _ = ctx;
            true
        }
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
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    );

    fn deactivate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    );

    fn poll_async(
        &mut self,
        _active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn retry_active(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.activate_tab(active_tab, ctx);
    }

    fn on_theme_or_locale(
        &mut self,
        _active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn unmount(&mut self, _ctx: &mut WidgetContext<'_>) {}
}

pub struct TabbedInstrumentHost<W: InstrumentTabWidget> {
    view: W,
    tabs: Vec<TabSlot<W::TabConfig, W::TabWarm>>,
    active_tab: usize,
    missing_policy: FollowMissingTabPolicy,
}

impl<W: InstrumentTabWidget> TabbedInstrumentHost<W> {
    pub fn mount(
        body_slot: NodeId,
        toolbar_slot: NodeId,
        specs: Vec<InstrumentTabSpec>,
        active_tab: usize,
        mut warm_by_tab: ahash::AHashMap<TabId, WarmPayload>,
        missing_policy: FollowMissingTabPolicy,
        ctx: &mut WidgetContext<'_>,
    ) -> Self {
        let mut view = W::mount_view(body_slot, toolbar_slot, ctx);
        let mut tabs = if specs.is_empty() {
            vec![TabSlot {
                id: TabId::generate(),
                selection: None,
                pinned: true,
                config: view.default_new_tab_config(ctx),
                warm: None,
                status: WidgetStatusState::Ready,
                has_content: true,
            }]
        } else {
            specs
                .into_iter()
                .map(|spec| {
                    let mut config = spec
                        .config
                        .and_then(|raw| raw.decode::<W::TabConfig>())
                        .unwrap_or_else(|| view.default_new_tab_config(ctx));
                    if let Some(sel) = &spec.selection {
                        view.sanitize_tab_config(sel, &mut config, ctx);
                    }
                    let warm = warm_by_tab
                        .remove(&spec.id)
                        .and_then(|p| p.downcast::<W::TabWarm>().ok().map(|b| *b));
                    TabSlot {
                        id: spec.id,
                        selection: spec.selection,
                        pinned: spec.pinned,
                        config,
                        warm,
                        status: WidgetStatusState::Ready,
                        has_content: true,
                    }
                })
                .collect()
        };
        let active_idx = active_tab.min(tabs.len().saturating_sub(1));
        view.activate_tab(&mut tabs[active_idx], ctx);
        let st = tabs[active_idx].status.clone();
        let has_content = tabs[active_idx].has_content;
        ctx.set_status(st, has_content);
        Self {
            view,
            tabs,
            active_tab: active_idx,
            missing_policy,
        }
    }

    pub const fn view(&self) -> &W {
        &self.view
    }

    pub fn active_tab_id(&self) -> Option<TabId> {
        self.tabs.get(self.active_tab).map(|t| t.id.clone())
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

    pub fn tab_headers(&self, host: &WidgetHost) -> Vec<TabHeaderItem> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(idx, tab)| TabHeaderItem {
                id: tab.id.clone(),
                label: self.view.tab_label(tab, host),
                selection: tab.selection.clone(),
                pinned: tab.pinned,
                active: idx == self.active_tab,
            })
            .collect()
    }

    fn sync_active_surface(&self, ctx: &mut WidgetContext<'_>) {
        if let Some(tab) = self.tabs.get(self.active_tab) {
            ctx.set_status(tab.status.clone(), tab.has_content);
        }
    }

    fn switch_to_index(&mut self, index: usize, local_user: bool, ctx: &mut WidgetContext<'_>) {
        if index >= self.tabs.len() || index == self.active_tab {
            return;
        }
        let prev = self.active_tab;
        self.view.deactivate_tab(&mut self.tabs[prev], ctx);
        self.active_tab = index;
        self.view.activate_tab(&mut self.tabs[index], ctx);
        self.sync_active_surface(ctx);
        ctx.mark_tabs_dirty();
        ctx.mark_config_dirty();
        if local_user && let Some(sel) = self.tabs[index].selection.clone() {
            ctx.publish_follow(sel);
        }
    }

    pub fn add_tab(
        &mut self,
        selection: Option<InstrumentSelection>,
        pinned: bool,
        local_user: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> TabId {
        if !W::ALLOW_DUPLICATE_INSTRUMENTS
            && let Some(sel) = &selection
            && let Some(existing_idx) = self
                .tabs
                .iter()
                .position(|t| t.selection.as_ref() == Some(sel))
        {
            if pinned {
                self.tabs[existing_idx].pinned = true;
            }
            self.switch_to_index(existing_idx, local_user, ctx);
            return self.tabs[existing_idx].id.clone();
        }
        let prev = self.active_tab;
        self.view.deactivate_tab(&mut self.tabs[prev], ctx);

        let mut config = self.view.default_new_tab_config(ctx);
        if let Some(sel) = &selection {
            self.view.sanitize_tab_config(sel, &mut config, ctx);
        }
        let id = TabId::generate();
        let slot = TabSlot {
            id: id.clone(),
            selection: selection.clone(),
            pinned,
            config,
            warm: None,
            status: WidgetStatusState::Ready,
            has_content: true,
        };
        self.tabs.push(slot);
        let new_idx = self.tabs.len() - 1;
        self.active_tab = new_idx;
        self.view.activate_tab(&mut self.tabs[new_idx], ctx);
        self.sync_active_surface(ctx);
        ctx.mark_tabs_dirty();
        ctx.mark_config_dirty();
        if local_user && let Some(sel) = selection {
            ctx.publish_follow(sel);
        }
        id
    }

    pub fn close_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        let Some(pos) = self.tabs.iter().position(|t| &t.id == tab_id) else {
            return false;
        };
        if self.tabs.len() <= 1 {
            self.view.deactivate_tab(&mut self.tabs[0], ctx);
            self.tabs[0].selection = None;
            self.tabs[0].pinned = true;
            self.tabs[0].config = self.view.default_new_tab_config(ctx);
            self.tabs[0].warm = None;
            self.view.activate_tab(&mut self.tabs[0], ctx);
            self.sync_active_surface(ctx);
            ctx.mark_tabs_dirty();
            ctx.mark_config_dirty();
            return true;
        }
        let was_active = pos == self.active_tab;
        if was_active {
            self.view.deactivate_tab(&mut self.tabs[pos], ctx);
        }
        self.tabs.remove(pos);
        if was_active {
            let next_idx = pos.min(self.tabs.len() - 1);
            self.active_tab = next_idx;
            self.view.activate_tab(&mut self.tabs[next_idx], ctx);
            self.sync_active_surface(ctx);
            if let Some(sel) = self.tabs[next_idx].selection.clone() {
                ctx.publish_follow(sel);
            }
        } else if pos < self.active_tab {
            self.active_tab -= 1;
        }
        ctx.mark_tabs_dirty();
        ctx.mark_config_dirty();
        true
    }

    pub fn pin_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|t| &t.id == tab_id) else {
            return false;
        };
        if tab.pinned {
            return false;
        }
        tab.pinned = true;
        ctx.mark_tabs_dirty();
        ctx.mark_config_dirty();
        true
    }

    pub fn replace_tab_selection(
        &mut self,
        tab_id: &TabId,
        selection: InstrumentSelection,
        local_user: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        if !self.view.accepts_instrument(&selection, ctx) {
            return false;
        }
        let Some(pos) = self.tabs.iter().position(|t| &t.id == tab_id) else {
            return false;
        };
        if !W::ALLOW_DUPLICATE_INSTRUMENTS
            && let Some(existing_idx) = self
                .tabs
                .iter()
                .position(|t| t.selection.as_ref() == Some(&selection))
            && existing_idx != pos
        {
            self.tabs[existing_idx].pinned = true;
            self.switch_to_index(existing_idx, local_user, ctx);
            return true;
        }
        let is_active = pos == self.active_tab;
        if is_active {
            self.view.deactivate_tab(&mut self.tabs[pos], ctx);
        }
        let previous = self.tabs[pos].selection.replace(selection.clone());
        self.tabs[pos].pinned = true;
        self.tabs[pos].warm = None;
        if previous.as_ref() != Some(&selection) {
            self.view.on_tab_selection_changed(
                previous.as_ref(),
                &selection,
                &mut self.tabs[pos].config,
                ctx,
            );
        }
        self.view
            .sanitize_tab_config(&selection, &mut self.tabs[pos].config, ctx);
        if is_active {
            self.view.activate_tab(&mut self.tabs[pos], ctx);
            self.sync_active_surface(ctx);
        }
        ctx.mark_tabs_dirty();
        ctx.mark_config_dirty();
        if local_user && is_active {
            ctx.publish_follow(selection);
        }
        true
    }

    pub fn extract_tab(
        &mut self,
        tab_id: &TabId,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<ExtractedTab> {
        if self.tabs.len() <= 1 {
            return None;
        }
        let pos = self.tabs.iter().position(|t| &t.id == tab_id)?;
        let was_active = pos == self.active_tab;
        if was_active {
            self.view.deactivate_tab(&mut self.tabs[pos], ctx);
        }
        let removed = self.tabs.remove(pos);
        if was_active {
            let next_idx = pos.min(self.tabs.len() - 1);
            self.active_tab = next_idx;
            self.view.activate_tab(&mut self.tabs[next_idx], ctx);
            self.sync_active_surface(ctx);
        } else if pos < self.active_tab {
            self.active_tab -= 1;
        }
        ctx.mark_tabs_dirty();
        ctx.mark_config_dirty();
        let encoded = VersionedWidgetConfig::encode(&removed.config).ok();
        let spec = InstrumentTabSpec {
            id: removed.id,
            selection: removed.selection,
            pinned: true,
            config: encoded,
        };
        let warm = removed.warm.map(|w| Box::new(w) as WarmPayload);
        Some(ExtractedTab {
            widget_id: W::DESCRIPTOR.id.clone(),
            spec,
            warm,
        })
    }

    pub fn apply_follow(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        if !self.view.accepts_instrument(selection, ctx) {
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
            self.switch_to_index(existing_idx, false, ctx);
            return FollowOutcome::Accepted;
        }

        if let Some(empty_idx) = self.tabs.iter().position(|t| t.selection.is_none()) {
            let is_active = empty_idx == self.active_tab;
            if is_active {
                self.view.deactivate_tab(&mut self.tabs[empty_idx], ctx);
            } else {
                let prev = self.active_tab;
                self.view.deactivate_tab(&mut self.tabs[prev], ctx);
            }
            let previous = self.tabs[empty_idx].selection.replace(selection.clone());
            self.tabs[empty_idx].pinned =
                matches!(self.missing_policy, FollowMissingTabPolicy::AlwaysAppend);
            self.tabs[empty_idx].warm = None;
            if previous.as_ref() != Some(selection) {
                self.view.on_tab_selection_changed(
                    previous.as_ref(),
                    selection,
                    &mut self.tabs[empty_idx].config,
                    ctx,
                );
            }
            self.view
                .sanitize_tab_config(selection, &mut self.tabs[empty_idx].config, ctx);
            self.active_tab = empty_idx;
            self.view.activate_tab(&mut self.tabs[empty_idx], ctx);
            self.sync_active_surface(ctx);
            ctx.mark_tabs_dirty();
            ctx.mark_config_dirty();
            return FollowOutcome::Accepted;
        }

        match self.missing_policy {
            FollowMissingTabPolicy::PreviewSlot => {
                if let Some(preview_idx) = self.tabs.iter().position(|t| !t.pinned) {
                    let prev = self.active_tab;
                    self.view.deactivate_tab(&mut self.tabs[prev], ctx);
                    let previous = self.tabs[preview_idx].selection.replace(selection.clone());
                    self.tabs[preview_idx].warm = None;
                    if previous.as_ref() != Some(selection) {
                        self.view.on_tab_selection_changed(
                            previous.as_ref(),
                            selection,
                            &mut self.tabs[preview_idx].config,
                            ctx,
                        );
                    }
                    self.view.sanitize_tab_config(
                        selection,
                        &mut self.tabs[preview_idx].config,
                        ctx,
                    );
                    self.active_tab = preview_idx;
                    self.view.activate_tab(&mut self.tabs[preview_idx], ctx);
                    self.sync_active_surface(ctx);
                    ctx.mark_tabs_dirty();
                    ctx.mark_config_dirty();
                } else {
                    self.add_tab(Some(selection.clone()), false, false, ctx);
                }
            }
            FollowMissingTabPolicy::AlwaysAppend => {
                self.add_tab(Some(selection.clone()), true, false, ctx);
            }
        }
        FollowOutcome::Accepted
    }

    pub fn snapshot_content(&self) -> PaneContentSpec {
        let tabs = self
            .tabs
            .iter()
            .map(|tab| InstrumentTabSpec {
                id: tab.id.clone(),
                selection: tab.selection.clone(),
                pinned: tab.pinned,
                config: VersionedWidgetConfig::encode(&tab.config).ok(),
            })
            .collect();
        PaneContentSpec::TabbedWidget {
            widget_id: SmolStr::new(W::DESCRIPTOR.id.as_str()),
            tabs,
            active_tab: self.active_tab,
        }
    }

    pub fn dehydrate_all(
        &mut self,
        ctx: &mut WidgetContext<'_>,
    ) -> Vec<(Option<TabId>, WarmPayload)> {
        if let Some(active) = self.tabs.get_mut(self.active_tab) {
            self.view.deactivate_tab(active, ctx);
        }
        let mut out = Vec::with_capacity(self.tabs.len());
        for tab in &mut self.tabs {
            if let Some(warm) = tab.warm.take() {
                out.push((Some(tab.id.clone()), Box::new(warm) as WarmPayload));
            }
        }
        out
    }
}

pub(crate) trait ErasedWidget {
    fn descriptor(&self) -> WidgetDescriptor;
    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>);
    fn retry(&mut self, ctx: &mut WidgetContext<'_>);
    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>);
    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome;
    fn active_tab_id(&self) -> Option<TabId>;
    fn active_selection(&self) -> Option<InstrumentSelection>;
    fn selection_for_tab(&self, tab_id: &TabId) -> Option<InstrumentSelection>;
    fn tab_headers(&self, host: &WidgetHost) -> Option<Vec<TabHeaderItem>>;
    fn activate_tab_by_id(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool;
    fn add_tab(
        &mut self,
        selection: Option<InstrumentSelection>,
        pinned: bool,
        local_user: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<TabId>;
    fn close_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool;
    fn pin_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool;
    fn replace_tab_selection(
        &mut self,
        tab_id: &TabId,
        selection: InstrumentSelection,
        local_user: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> bool;
    fn extract_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> Option<ExtractedTab>;
    fn snapshot_content(&self) -> PaneContentSpec;
    fn dehydrate(&mut self, ctx: &mut WidgetContext<'_>) -> Vec<(Option<TabId>, WarmPayload)>;
    fn unmount(&mut self, ctx: &mut WidgetContext<'_>);
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

pub(crate) struct PlainWidgetAdapter<W: Widget> {
    inner: W,
}

impl<W: Widget> PlainWidgetAdapter<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self { inner }
    }
}

impl<W: Widget> ErasedWidget for PlainWidgetAdapter<W> {
    fn descriptor(&self) -> WidgetDescriptor {
        W::DESCRIPTOR
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.inner.poll_async(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.inner.retry(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.inner.on_theme_or_locale(ctx);
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.inner.on_follow_instrument(selection, ctx)
    }

    fn active_tab_id(&self) -> Option<TabId> {
        None
    }

    fn active_selection(&self) -> Option<InstrumentSelection> {
        None
    }

    fn selection_for_tab(&self, _tab_id: &TabId) -> Option<InstrumentSelection> {
        None
    }

    fn tab_headers(&self, _host: &WidgetHost) -> Option<Vec<TabHeaderItem>> {
        None
    }

    fn activate_tab_by_id(&mut self, _tab_id: &TabId, _ctx: &mut WidgetContext<'_>) -> bool {
        false
    }

    fn add_tab(
        &mut self,
        _selection: Option<InstrumentSelection>,
        _pinned: bool,
        _local_user: bool,
        _ctx: &mut WidgetContext<'_>,
    ) -> Option<TabId> {
        None
    }

    fn close_tab(&mut self, _tab_id: &TabId, _ctx: &mut WidgetContext<'_>) -> bool {
        false
    }

    fn pin_tab(&mut self, _tab_id: &TabId, _ctx: &mut WidgetContext<'_>) -> bool {
        false
    }

    fn replace_tab_selection(
        &mut self,
        _tab_id: &TabId,
        _selection: InstrumentSelection,
        _local_user: bool,
        _ctx: &mut WidgetContext<'_>,
    ) -> bool {
        false
    }

    fn extract_tab(
        &mut self,
        _tab_id: &TabId,
        _ctx: &mut WidgetContext<'_>,
    ) -> Option<ExtractedTab> {
        None
    }

    fn snapshot_content(&self) -> PaneContentSpec {
        let cfg = self.inner.config();
        let encoded = VersionedWidgetConfig::encode(&cfg).ok();
        PaneContentSpec::Widget {
            widget_id: SmolStr::new(W::DESCRIPTOR.id.as_str()),
            config: encoded,
        }
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Vec<(Option<TabId>, WarmPayload)> {
        self.inner
            .dehydrate()
            .map(|w| vec![(None, Box::new(w) as WarmPayload)])
            .unwrap_or_default()
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.inner.unmount(ctx);
    }

    fn as_any(&self) -> &dyn Any {
        &self.inner
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        &mut self.inner
    }
}

impl<W: InstrumentTabWidget> ErasedWidget for TabbedInstrumentHost<W> {
    fn descriptor(&self) -> WidgetDescriptor {
        W::DESCRIPTOR
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            self.view.poll_async(tab, ctx);
            let st = tab.status.clone();
            let has_content = tab.has_content;
            ctx.set_status(st, has_content);
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            self.view.retry_active(tab, ctx);
            let st = tab.status.clone();
            let has_content = tab.has_content;
            ctx.set_status(st, has_content);
        }
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            self.view.on_theme_or_locale(tab, ctx);
        }
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.apply_follow(selection, ctx)
    }

    fn active_tab_id(&self) -> Option<TabId> {
        TabbedInstrumentHost::active_tab_id(self)
    }

    fn active_selection(&self) -> Option<InstrumentSelection> {
        self.active_selection()
    }

    fn selection_for_tab(&self, tab_id: &TabId) -> Option<InstrumentSelection> {
        TabbedInstrumentHost::selection_for_tab(self, tab_id)
    }

    fn tab_headers(&self, host: &WidgetHost) -> Option<Vec<TabHeaderItem>> {
        Some(self.tab_headers(host))
    }

    fn activate_tab_by_id(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        let Some(idx) = self.tabs.iter().position(|t| &t.id == tab_id) else {
            return false;
        };
        self.switch_to_index(idx, true, ctx);
        true
    }

    fn add_tab(
        &mut self,
        selection: Option<InstrumentSelection>,
        pinned: bool,
        local_user: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<TabId> {
        Some(TabbedInstrumentHost::add_tab(
            self, selection, pinned, local_user, ctx,
        ))
    }

    fn close_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        TabbedInstrumentHost::close_tab(self, tab_id, ctx)
    }

    fn pin_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        TabbedInstrumentHost::pin_tab(self, tab_id, ctx)
    }

    fn replace_tab_selection(
        &mut self,
        tab_id: &TabId,
        selection: InstrumentSelection,
        local_user: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        TabbedInstrumentHost::replace_tab_selection(self, tab_id, selection, local_user, ctx)
    }

    fn extract_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> Option<ExtractedTab> {
        TabbedInstrumentHost::extract_tab(self, tab_id, ctx)
    }

    fn snapshot_content(&self) -> PaneContentSpec {
        TabbedInstrumentHost::snapshot_content(self)
    }

    fn dehydrate(&mut self, ctx: &mut WidgetContext<'_>) -> Vec<(Option<TabId>, WarmPayload)> {
        self.dehydrate_all(ctx)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            self.view.deactivate_tab(tab, ctx);
        }
        self.view.unmount(ctx);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
