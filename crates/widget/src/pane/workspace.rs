use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use app_config::workspace::{
    FollowGroup, PaneContentSpec, PaneSpec, SplitOrientation, SplitRatio,
    WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceLayout, WorkspacesDocument,
};
use market_participants_model::market::selection::InstrumentSelection;
use smol_str::SmolStr;
use ui_core::{
    app::Window,
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    reactive::{ReactiveRuntime, ScopeId},
    style::{Cursor, LayoutStyle, VisualStyle},
    tree::NodeId,
};
use ui_kit::{
    kit::{IconName, UiContext},
    theme::SurfaceRole,
};

use crate::{
    contract::{ErasedWidget, ExtractedTab, TabHeaderItem, WidgetContext, WidgetOutbox},
    descriptor::{DEFAULT_PANE_MIN_HEIGHT, DEFAULT_PANE_MIN_WIDTH},
    follow::{FollowMissingTabPolicy, FollowOutcome, InstrumentFollowHub},
    identity::{PaneId, SplitId, TabId, WidgetId, WidgetInstanceId, WorkspaceId},
    pane::{
        chrome::{ChromeAction, ChromeActionQueue, PaneChrome, mount_follow_picker_popover},
        drag::{DragOrigin, DropPreviewOverlay, PaneDragController, SashDragSession},
        gallery::{
            GalleryAction, GalleryOverlay, GalleryPhase, GalleryStateSnapshot,
            transform::{GalleryOpenParams, GalleryTickOutcome},
        },
        tree::{DockZone, SplitNode, SplitPlacement, SplitTree},
    },
    registry::{MountPayload, WidgetRegistry},
    services::{InstrumentPickerPurpose, InstrumentPickerRequest, PickerHandle, WidgetHost},
    status::{WidgetSurface, clear_children},
    warm_cache::{WarmKey, WorkspaceWarmCache},
};

pub const SASH_THICKNESS_PX: f32 = 6.0;

#[derive(Clone, Debug)]
enum StagePointerEvent {
    SashDown {
        split_id: SplitId,
        position: LogicalPoint,
    },
    PointerMove(LogicalPoint),
    PointerUp(LogicalPoint),
    PointerCancel,
    Escape,
}

type PointerEventQueue = Rc<RefCell<Vec<StagePointerEvent>>>;

struct SplitContainerNodes {
    container: NodeId,
    head_slot: NodeId,
    sash: NodeId,
    tail_slot: NodeId,
}

struct PaneRuntime {
    id: PaneId,
    chrome: PaneChrome,
    surface: WidgetSurface,
    widget: Option<Box<dyn ErasedWidget>>,
    scope: ScopeId,
    instance_id: WidgetInstanceId,
    follow_group: Option<FollowGroup>,
    active_picker: Option<PickerHandle>,
    retry_requested: Rc<RefCell<bool>>,
}

impl PaneRuntime {
    fn supports_follow(&self) -> bool {
        self.widget
            .as_ref()
            .is_some_and(|w| w.descriptor().instrument_role.supports_follow())
    }

    fn min_size(&self) -> LogicalSize {
        self.widget.as_ref().map_or_else(
            || LogicalSize::new(px(DEFAULT_PANE_MIN_WIDTH), px(DEFAULT_PANE_MIN_HEIGHT)),
            |w| w.descriptor().min_size,
        )
    }

    fn snapshot(&self) -> PaneSpec {
        let content = match &self.widget {
            Some(w) => w.snapshot_content(),
            None => PaneContentSpec::Empty,
        };
        PaneSpec {
            id: self.id.clone(),
            content,
            follow_group: self.follow_group,
        }
    }
}

pub struct StageEnv<'a> {
    pub window: &'a mut Window,
    pub reactive: &'a mut ReactiveRuntime,
    pub registry: &'a WidgetRegistry,
    pub host: &'a WidgetHost,
}

impl<'a> StageEnv<'a> {
    pub fn new(
        window: &'a mut Window,
        reactive: &'a mut ReactiveRuntime,
        registry: &'a WidgetRegistry,
        host: &'a WidgetHost,
    ) -> Self {
        Self {
            window,
            reactive,
            registry,
            host,
        }
    }
}

pub struct WorkspaceStage {
    workspace_id: WorkspaceId,
    stage_root: NodeId,
    layout_root: NodeId,
    hidden_park: NodeId,
    tree: SplitTree,
    panes: AHashMap<PaneId, PaneRuntime>,
    split_containers: AHashMap<SplitId, SplitContainerNodes>,
    maximized: Option<PaneId>,
    follow_hub: InstrumentFollowHub,
    missing_tab_policy: FollowMissingTabPolicy,
    actions: ChromeActionQueue,
    pointer_events: PointerEventQueue,
    drag: PaneDragController,
    drop_overlay: DropPreviewOverlay,
    gallery: GalleryOverlay,
    gallery_needs_refresh: bool,
    follow_popover: Option<(PaneId, NodeId)>,
    document_dirty: bool,
}

impl WorkspaceStage {
    pub fn mount(
        env: &mut StageEnv<'_>,
        parent: NodeId,
        workspace_id: WorkspaceId,
        layout: &WorkspaceLayout,
        warm_cache: &mut WorkspaceWarmCache,
        missing_tab_policy: FollowMissingTabPolicy,
    ) -> Self {
        let theme = env.host.current_theme(env.reactive);
        let mut ui = UiContext::new(env.window, theme);
        let stage_root = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let layout_root = ui.mount_box(
            stage_root,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let hidden_park = ui.mount_box(
            stage_root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let drop_overlay = DropPreviewOverlay::mount(&mut ui, stage_root);
        let gallery = GalleryOverlay::mount(&mut ui, stage_root);

        let pointer_events: PointerEventQueue = Rc::new(RefCell::new(Vec::new()));
        wire_stage_pointer_events(ui.window, stage_root, Rc::clone(&pointer_events));

        let (tree, pane_specs) = SplitTree::from_layout(layout);
        let actions: ChromeActionQueue = Rc::new(RefCell::new(Vec::new()));
        let mut stage = Self {
            workspace_id,
            stage_root,
            layout_root,
            hidden_park,
            tree,
            panes: AHashMap::with_capacity(pane_specs.len().max(4)),
            split_containers: AHashMap::new(),
            maximized: None,
            follow_hub: InstrumentFollowHub::new(),
            missing_tab_policy,
            actions,
            pointer_events,
            drag: PaneDragController::default(),
            drop_overlay,
            gallery,
            gallery_needs_refresh: false,
            follow_popover: None,
            document_dirty: false,
        };

        let can_close = stage.tree.is_split();
        for spec in pane_specs {
            stage.mount_pane_spec(env, spec, warm_cache, can_close);
        }

        for pane in stage.panes.values() {
            if let (Some(group), Some(widget)) = (pane.follow_group, &pane.widget)
                && let Some(sel) = widget.active_selection()
            {
                stage.follow_hub.seed_silent(group, sel);
            }
        }

        stage.rebuild_split_dom(env.window, env.reactive, env.host);
        stage
    }

    pub const fn workspace_id(&self) -> &WorkspaceId {
        &self.workspace_id
    }

    pub const fn stage_root(&self) -> NodeId {
        self.stage_root
    }

    pub const fn tree(&self) -> &SplitTree {
        &self.tree
    }

    pub const fn maximized_pane(&self) -> Option<&PaneId> {
        self.maximized.as_ref()
    }

    pub const fn follow_hub(&self) -> &InstrumentFollowHub {
        &self.follow_hub
    }

    pub const fn gallery_phase(&self) -> GalleryPhase {
        self.gallery.phase()
    }

    pub fn gallery_state(&self, registry: &WidgetRegistry) -> GalleryStateSnapshot {
        self.gallery.snapshot(registry)
    }

    pub fn open_gallery(&mut self, pane_id: &PaneId, env: &mut StageEnv<'_>) -> bool {
        if self.gallery.phase().is_active() || !self.panes.contains_key(pane_id) {
            return false;
        }
        self.close_follow_popover(env.window);
        let stage_origin = env
            .window
            .tree
            .geometry(self.stage_root)
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let layout_size = env
            .window
            .tree
            .geometry(self.layout_root)
            .map(|g| g.world_rect.size)
            .filter(|s| s.width.value() > 1.0 && s.height.value() > 1.0)
            .unwrap_or(env.window.viewport);
        let (pane_container, current_widget, start_rect) = {
            let Some(pane) = self.panes.get(pane_id) else {
                return false;
            };
            let container = pane.chrome.container;
            let current = pane.widget.as_ref().map(|w| w.descriptor().id.clone());
            let rect = env
                .window
                .tree
                .geometry(container)
                .map(|g| {
                    LogicalRect::new(
                        px(g.world_rect.origin.x.value() - stage_origin.x.value()),
                        px(g.world_rect.origin.y.value() - stage_origin.y.value()),
                        g.world_rect.size.width,
                        g.world_rect.size.height,
                    )
                })
                .unwrap_or_else(|| {
                    LogicalRect::new(px(0.0), px(0.0), layout_size.width, layout_size.height)
                });
            (container, current, rect)
        };

        let theme = env.host.current_theme(env.reactive);
        {
            let mut ui = UiContext::new(env.window, Arc::clone(&theme));
            if let Some(pane) = self.panes.get(pane_id) {
                pane.chrome.set_morph_surface(&mut ui, true);
            }
            self.gallery.begin_open(
                &mut ui,
                GalleryOpenParams {
                    pane_id: pane_id.clone(),
                    current_widget,
                    start_rect,
                    layout_size,
                    registry: env.registry,
                    lang: &env.host.language,
                },
            );
        }
        self.rebuild_split_dom(env.window, env.reactive, env.host);
        let _ = env
            .window
            .tree
            .reparent(pane_container, self.gallery.morph_pane_layer());

        if env.window.timeline.reduce_motion() {
            let mut ui = UiContext::new(env.window, theme);
            let _ = self
                .gallery
                .tick_animation(&mut ui, self.hidden_park, Some(pane_container));
        }
        true
    }

    pub fn close_gallery(
        &mut self,
        selected_widget: Option<WidgetId>,
        env: &mut StageEnv<'_>,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        if !matches!(
            self.gallery.phase(),
            GalleryPhase::Open | GalleryPhase::Opening
        ) {
            return false;
        }
        let Some(pane_id) = self.gallery.active_pane().cloned() else {
            return false;
        };
        if let Some(widget_id) = selected_widget {
            self.set_pane_widget(&pane_id, &widget_id, env, warm_cache);
        }
        let pane_container = self.panes.get(&pane_id).map(|p| p.chrome.container);
        let theme = env.host.current_theme(env.reactive);
        let finished_now = {
            let mut ui = UiContext::new(env.window, Arc::clone(&theme));
            if let Some(pane) = self.panes.get(&pane_id) {
                pane.chrome.set_morph_surface(&mut ui, true);
            }
            let started = self.gallery.begin_close(
                &mut ui,
                self.stage_root,
                self.layout_root,
                pane_container,
            );
            if !started {
                return false;
            }
            if ui.window.timeline.reduce_motion() {
                matches!(
                    self.gallery
                        .tick_animation(&mut ui, self.hidden_park, pane_container),
                    GalleryTickOutcome::Closed(_)
                )
            } else {
                false
            }
        };
        if finished_now {
            self.restore_pane_after_gallery(&pane_id, env.window, env.reactive, env.host);
        }
        true
    }

    fn restore_pane_after_gallery(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let theme = host.current_theme(reactive);
        {
            let mut ui = UiContext::new(window, theme);
            if let Some(pane) = self.panes.get(pane_id) {
                pane.chrome.set_morph_surface(&mut ui, false);
            }
        }
        self.rebuild_split_dom(window, reactive, host);
    }

    fn cancel_gallery_immediate(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        if !self.gallery.phase().is_active() {
            return;
        }
        let theme = host.current_theme(reactive);
        let closed_pane = {
            let mut ui = UiContext::new(window, theme);
            self.gallery.force_close(&mut ui)
        };
        if let Some(pid) = closed_pane {
            self.restore_pane_after_gallery(&pid, window, reactive, host);
        }
    }

    pub fn take_document_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.document_dirty, false)
    }

    pub fn pane_ids(&self) -> Vec<PaneId> {
        self.tree.pane_ids()
    }

    pub fn pane_count(&self) -> usize {
        self.panes.len()
    }

    pub fn pane_container(&self, pane_id: &PaneId) -> Option<NodeId> {
        self.panes.get(pane_id).map(|p| p.chrome.container)
    }

    pub fn sash_node(&self, split_id: SplitId) -> Option<NodeId> {
        self.split_containers.get(&split_id).map(|n| n.sash)
    }

    pub fn pane_follow_group(&self, pane_id: &PaneId) -> Option<FollowGroup> {
        self.panes.get(pane_id).and_then(|p| p.follow_group)
    }

    pub fn pane_tab_headers(
        &self,
        pane_id: &PaneId,
        host: &WidgetHost,
    ) -> Option<Vec<TabHeaderItem>> {
        self.panes
            .get(pane_id)
            .and_then(|p| p.widget.as_ref())
            .and_then(|w| w.tab_headers(host))
    }

    pub fn pane_widget_ref<T: 'static>(&self, pane_id: &PaneId) -> Option<&T> {
        self.panes
            .get(pane_id)
            .and_then(|p| p.widget.as_ref())
            .and_then(|w| w.as_any().downcast_ref::<T>())
    }

    pub fn pane_widget_mut<T: 'static>(&mut self, pane_id: &PaneId) -> Option<&mut T> {
        self.panes
            .get_mut(pane_id)
            .and_then(|p| p.widget.as_mut())
            .and_then(|w| w.as_any_mut().downcast_mut::<T>())
    }

    pub fn snapshot_layout(&self) -> WorkspaceLayout {
        self.tree.to_layout(&|pane_id| {
            self.panes
                .get(pane_id)
                .map(PaneRuntime::snapshot)
                .unwrap_or_else(|| PaneSpec {
                    id: pane_id.clone(),
                    content: PaneContentSpec::Empty,
                    follow_group: None,
                })
        })
    }

    pub fn with_pane_widget<R>(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
        f: impl FnOnce(&mut dyn std::any::Any, &mut WidgetContext<'_>) -> R,
    ) -> Option<R> {
        let mut outbox = WidgetOutbox::default();
        let result = {
            let pane = self.panes.get_mut(pane_id)?;
            let widget = pane.widget.as_mut()?;
            let theme = host.current_theme(reactive);
            let mut ctx = WidgetContext {
                ui: UiContext::new(window, theme),
                reactive,
                host,
                scope: pane.scope,
                pane_id: pane.id.clone(),
                instance_id: pane.instance_id,
                surface: &mut pane.surface,
                outbox: &mut outbox,
            };
            f(widget.as_any_mut(), &mut ctx)
        };
        self.handle_pane_outbox(pane_id, outbox, window, reactive, host);
        self.flush_follow_hub(window, reactive, host);
        Some(result)
    }

    pub fn split_pane(
        &mut self,
        target: &PaneId,
        orientation: SplitOrientation,
        placement: SplitPlacement,
        env: &mut StageEnv<'_>,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> Option<PaneId> {
        self.cancel_gallery_immediate(env.window, env.reactive, env.host);
        self.close_follow_popover(env.window);
        if self.maximized.is_some() {
            self.maximized = None;
        }
        let new_spec = PaneSpec::empty();
        let new_id = new_spec.id.clone();
        self.tree
            .split_pane(target, orientation, placement, new_id.clone())?;
        self.mount_pane_spec(env, new_spec, warm_cache, true);
        self.sync_close_buttons(env.window, env.reactive, env.host);
        self.rebuild_split_dom(env.window, env.reactive, env.host);
        self.document_dirty = true;
        Some(new_id)
    }

    pub fn close_pane(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        self.cancel_gallery_immediate(window, reactive, host);
        self.close_follow_popover(window);
        if !self.tree.remove_pane(pane_id) {
            return false;
        }
        if self.maximized.as_ref() == Some(pane_id) {
            self.maximized = None;
        }
        if let Some(mut pane) = self.panes.remove(pane_id) {
            unmount_pane_runtime(&mut pane, window, reactive, host);
        }
        warm_cache.remove_pane(&self.workspace_id, pane_id);
        self.sync_close_buttons(window, reactive, host);
        self.rebuild_split_dom(window, reactive, host);
        self.document_dirty = true;
        true
    }

    pub fn dock_pane(
        &mut self,
        source: &PaneId,
        target: &PaneId,
        zone: DockZone,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        self.close_follow_popover(window);
        if self.maximized.is_some() {
            self.maximized = None;
        }
        if !self.tree.dock_pane(source, target, zone) {
            return false;
        }
        self.rebuild_split_dom(window, reactive, host);
        self.document_dirty = true;
        true
    }

    pub fn swap_panes(
        &mut self,
        a: &PaneId,
        b: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        self.dock_pane(a, b, DockZone::CenterSwap, window, reactive, host)
    }

    pub fn toggle_maximize(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        if !self.panes.contains_key(pane_id) {
            return false;
        }
        self.close_follow_popover(window);
        if self.maximized.as_ref() == Some(pane_id) {
            self.maximized = None;
        } else {
            self.maximized = Some(pane_id.clone());
        }
        let max_id = self.maximized.clone();
        let theme = host.current_theme(reactive);
        let mut ui = UiContext::new(window, theme);
        for (id, pane) in &mut self.panes {
            pane.chrome
                .set_maximized(&mut ui, max_id.as_ref() == Some(id));
        }
        self.rebuild_split_dom(window, reactive, host);
        true
    }

    pub fn set_pane_widget(
        &mut self,
        pane_id: &PaneId,
        widget_id: &WidgetId,
        env: &mut StageEnv<'_>,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        let Some(reg) = env.registry.get(widget_id) else {
            return false;
        };
        let content = reg.default_content();
        self.set_pane_content(pane_id, content, env, warm_cache)
    }

    pub fn set_pane_content(
        &mut self,
        pane_id: &PaneId,
        content: PaneContentSpec,
        env: &mut StageEnv<'_>,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        if !self.panes.contains_key(pane_id) {
            return false;
        }
        self.close_follow_popover(env.window);
        let can_close = self.tree.is_split();
        if let Some(mut old) = self.panes.remove(pane_id) {
            unmount_pane_runtime(&mut old, env.window, env.reactive, env.host);
        }
        warm_cache.remove_pane(&self.workspace_id, pane_id);
        let spec = PaneSpec {
            id: pane_id.clone(),
            content,
            follow_group: None,
        };
        self.mount_pane_spec(env, spec, warm_cache, can_close);
        self.rebuild_split_dom(env.window, env.reactive, env.host);
        self.document_dirty = true;
        true
    }

    pub fn set_pane_follow_group(
        &mut self,
        pane_id: &PaneId,
        group: Option<FollowGroup>,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        self.close_follow_popover(window);
        let (supports, changed) = {
            let Some(pane) = self.panes.get_mut(pane_id) else {
                return false;
            };
            if !pane.supports_follow() {
                return false;
            }
            let changed = pane.follow_group != group;
            pane.follow_group = group;
            let theme = host.current_theme(reactive);
            let mut ui = UiContext::new(window, theme);
            pane.chrome.set_follow_state(&mut ui, true, group);
            (true, changed)
        };
        if !supports {
            return false;
        }
        if changed {
            self.document_dirty = true;
        }
        if let Some(target_group) = group {
            if let Some(existing_sel) = self.follow_hub.current_selection(target_group).cloned() {
                let mut outbox = WidgetOutbox::default();
                if let Some(pane) = self.panes.get_mut(pane_id)
                    && let Some(widget) = pane.widget.as_mut()
                {
                    let theme = host.current_theme(reactive);
                    let mut ctx = WidgetContext {
                        ui: UiContext::new(window, theme),
                        reactive,
                        host,
                        scope: pane.scope,
                        pane_id: pane.id.clone(),
                        instance_id: pane.instance_id,
                        surface: &mut pane.surface,
                        outbox: &mut outbox,
                    };
                    let _ = widget.on_follow_instrument(&existing_sel, &mut ctx);
                }
                outbox.publish_follow = None;
                self.handle_pane_outbox(pane_id, outbox, window, reactive, host);
            } else if let Some(sel) = self
                .panes
                .get(pane_id)
                .and_then(|p| p.widget.as_ref())
                .and_then(|w| w.active_selection())
            {
                self.follow_hub.seed_silent(target_group, sel);
            }
        }
        true
    }

    pub fn open_follow_picker(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        if let Some((open_pane, _)) = &self.follow_popover
            && open_pane == pane_id
        {
            self.close_follow_popover(window);
            return false;
        }
        self.close_follow_popover(window);
        let Some(pane) = self.panes.get(pane_id) else {
            return false;
        };
        if !pane.supports_follow() {
            return false;
        }
        let stage_origin = window
            .tree
            .geometry(self.stage_root)
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let badge_rect = window
            .tree
            .geometry(pane.chrome.follow_slot)
            .map_or(LogicalRect::default(), |g| g.world_rect);
        let anchor_x = (badge_rect.origin.x.value() - stage_origin.x.value() - 96.0).max(8.0);
        let anchor_y = (badge_rect.origin.y.value() - stage_origin.y.value()
            + badge_rect.size.height.value()
            + 4.0)
            .max(32.0);
        let current = pane.follow_group;
        let theme = host.current_theme(reactive);
        let mut ui = UiContext::new(window, theme);
        let node = mount_follow_picker_popover(
            &mut ui,
            self.stage_root,
            LogicalPoint::new(px(anchor_x), px(anchor_y)),
            pane_id.clone(),
            current,
            Rc::clone(&self.actions),
        );
        self.follow_popover = Some((pane_id.clone(), node));
        true
    }

    pub fn close_follow_popover(&mut self, window: &mut Window) {
        if let Some((_, node)) = self.follow_popover.take() {
            window.remove_node(node);
        }
    }

    pub fn activate_tab(
        &mut self,
        pane_id: &PaneId,
        tab_id: &TabId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        let mut outbox = WidgetOutbox::default();
        let ok = {
            let Some(pane) = self.panes.get_mut(pane_id) else {
                return false;
            };
            let Some(widget) = pane.widget.as_mut() else {
                return false;
            };
            let theme = host.current_theme(reactive);
            let mut ctx = WidgetContext {
                ui: UiContext::new(window, theme),
                reactive,
                host,
                scope: pane.scope,
                pane_id: pane.id.clone(),
                instance_id: pane.instance_id,
                surface: &mut pane.surface,
                outbox: &mut outbox,
            };
            widget.activate_tab_by_id(tab_id, &mut ctx)
        };
        if ok {
            self.handle_pane_outbox(pane_id, outbox, window, reactive, host);
            self.flush_follow_hub(window, reactive, host);
        }
        ok
    }

    pub fn add_tab(
        &mut self,
        pane_id: &PaneId,
        selection: Option<InstrumentSelection>,
        pinned: bool,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> Option<TabId> {
        let mut outbox = WidgetOutbox::default();
        let tab_id = {
            let pane = self.panes.get_mut(pane_id)?;
            let widget = pane.widget.as_mut()?;
            let theme = host.current_theme(reactive);
            let mut ctx = WidgetContext {
                ui: UiContext::new(window, theme),
                reactive,
                host,
                scope: pane.scope,
                pane_id: pane.id.clone(),
                instance_id: pane.instance_id,
                surface: &mut pane.surface,
                outbox: &mut outbox,
            };
            widget.add_tab(selection, pinned, true, &mut ctx)?
        };
        self.handle_pane_outbox(pane_id, outbox, window, reactive, host);
        self.flush_follow_hub(window, reactive, host);
        Some(tab_id)
    }

    pub fn close_tab(
        &mut self,
        pane_id: &PaneId,
        tab_id: &TabId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        let mut outbox = WidgetOutbox::default();
        let ok = {
            let Some(pane) = self.panes.get_mut(pane_id) else {
                return false;
            };
            let Some(widget) = pane.widget.as_mut() else {
                return false;
            };
            let theme = host.current_theme(reactive);
            let mut ctx = WidgetContext {
                ui: UiContext::new(window, theme),
                reactive,
                host,
                scope: pane.scope,
                pane_id: pane.id.clone(),
                instance_id: pane.instance_id,
                surface: &mut pane.surface,
                outbox: &mut outbox,
            };
            widget.close_tab(tab_id, &mut ctx)
        };
        if ok {
            warm_cache.remove_tab(&self.workspace_id, pane_id, tab_id);
            self.handle_pane_outbox(pane_id, outbox, window, reactive, host);
            self.flush_follow_hub(window, reactive, host);
        }
        ok
    }

    pub fn pin_tab(
        &mut self,
        pane_id: &PaneId,
        tab_id: &TabId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        let mut outbox = WidgetOutbox::default();
        let ok = {
            let Some(pane) = self.panes.get_mut(pane_id) else {
                return false;
            };
            let Some(widget) = pane.widget.as_mut() else {
                return false;
            };
            let theme = host.current_theme(reactive);
            let mut ctx = WidgetContext {
                ui: UiContext::new(window, theme),
                reactive,
                host,
                scope: pane.scope,
                pane_id: pane.id.clone(),
                instance_id: pane.instance_id,
                surface: &mut pane.surface,
                outbox: &mut outbox,
            };
            widget.pin_tab(tab_id, &mut ctx)
        };
        if ok {
            self.handle_pane_outbox(pane_id, outbox, window, reactive, host);
        }
        ok
    }

    pub fn replace_tab_selection(
        &mut self,
        pane_id: &PaneId,
        tab_id: &TabId,
        selection: InstrumentSelection,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        let mut outbox = WidgetOutbox::default();
        let ok = {
            let Some(pane) = self.panes.get_mut(pane_id) else {
                return false;
            };
            let Some(widget) = pane.widget.as_mut() else {
                return false;
            };
            let theme = host.current_theme(reactive);
            let mut ctx = WidgetContext {
                ui: UiContext::new(window, theme),
                reactive,
                host,
                scope: pane.scope,
                pane_id: pane.id.clone(),
                instance_id: pane.instance_id,
                surface: &mut pane.surface,
                outbox: &mut outbox,
            };
            widget.replace_tab_selection(tab_id, selection, true, &mut ctx)
        };
        if ok {
            self.handle_pane_outbox(pane_id, outbox, window, reactive, host);
            self.flush_follow_hub(window, reactive, host);
        }
        ok
    }

    pub fn drag_tab_out_to_split(
        &mut self,
        source_pane: &PaneId,
        tab_id: &TabId,
        target_pane: &PaneId,
        zone: DockZone,
        env: &mut StageEnv<'_>,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> Option<PaneId> {
        let (orientation, placement) = zone
            .to_split()
            .unwrap_or((SplitOrientation::Horizontal, SplitPlacement::After));
        let mut outbox = WidgetOutbox::default();
        let extracted: ExtractedTab = {
            let pane = self.panes.get_mut(source_pane)?;
            let widget = pane.widget.as_mut()?;
            let theme = env.host.current_theme(env.reactive);
            let mut ctx = WidgetContext {
                ui: UiContext::new(env.window, theme),
                reactive: env.reactive,
                host: env.host,
                scope: pane.scope,
                pane_id: pane.id.clone(),
                instance_id: pane.instance_id,
                surface: &mut pane.surface,
                outbox: &mut outbox,
            };
            widget.extract_tab(tab_id, &mut ctx)?
        };
        self.handle_pane_outbox(source_pane, outbox, env.window, env.reactive, env.host);

        let new_pane_id = PaneId::generate();
        if let Some(warm) = extracted.warm {
            warm_cache.store(
                WarmKey::tab(
                    self.workspace_id.clone(),
                    new_pane_id.clone(),
                    extracted.spec.id.clone(),
                ),
                warm,
            );
        }
        let new_spec = PaneSpec {
            id: new_pane_id.clone(),
            content: PaneContentSpec::TabbedWidget {
                widget_id: SmolStr::new(extracted.widget_id.as_str()),
                tabs: vec![extracted.spec],
                active_tab: 0,
            },
            follow_group: None,
        };
        if self.maximized.is_some() {
            self.maximized = None;
        }
        self.tree
            .split_pane(target_pane, orientation, placement, new_pane_id.clone())?;
        self.mount_pane_spec(env, new_spec, warm_cache, true);
        self.sync_close_buttons(env.window, env.reactive, env.host);
        self.rebuild_split_dom(env.window, env.reactive, env.host);
        self.document_dirty = true;
        Some(new_pane_id)
    }

    pub fn begin_sash_drag(
        &mut self,
        split_id: SplitId,
        start_pos: LogicalPoint,
        window: &mut Window,
    ) -> bool {
        let Some(ratio) = self.tree.ratio(split_id) else {
            return false;
        };
        let Some(nodes) = self.split_containers.get(&split_id) else {
            return false;
        };
        let container_rect = window
            .tree
            .geometry(nodes.container)
            .map_or(LogicalRect::default(), |g| g.world_rect);
        let Some((orientation, head_min_sz, tail_min_sz)) = self.tree.split_children_min_sizes(
            split_id,
            &|pid| {
                self.panes.get(pid).map_or_else(
                    || LogicalSize::new(px(DEFAULT_PANE_MIN_WIDTH), px(DEFAULT_PANE_MIN_HEIGHT)),
                    PaneRuntime::min_size,
                )
            },
            SASH_THICKNESS_PX,
        ) else {
            return false;
        };
        let (container_extent, head_min, tail_min) = match orientation {
            SplitOrientation::Horizontal => (
                (container_rect.size.width.value() - SASH_THICKNESS_PX).max(1.0),
                head_min_sz.width.value(),
                tail_min_sz.width.value(),
            ),
            SplitOrientation::Vertical => (
                (container_rect.size.height.value() - SASH_THICKNESS_PX).max(1.0),
                head_min_sz.height.value(),
                tail_min_sz.height.value(),
            ),
        };
        self.drag.begin_sash(SashDragSession {
            split_id,
            orientation,
            original_ratio: ratio,
            start_pos,
            container_extent,
            head_min,
            tail_min,
        });
        window.interaction.capture_pointer(self.stage_root);
        true
    }

    pub fn update_sash_drag(&mut self, current_pos: LogicalPoint, window: &mut Window) -> bool {
        let Some(session) = self.drag.sash_drag.as_ref() else {
            return false;
        };
        let split_id = session.split_id;
        let next_ratio = session.compute_ratio(current_pos);
        self.apply_split_ratio(split_id, next_ratio, window)
    }

    pub fn cancel_sash_drag(&mut self, window: &mut Window) -> bool {
        window.interaction.release_pointer(self.stage_root);
        let Some((split_id, original)) = self.drag.cancel_sash() else {
            return false;
        };
        self.apply_split_ratio(split_id, original, window)
    }

    pub fn finish_sash_drag(&mut self, window: &mut Window) -> bool {
        window.interaction.release_pointer(self.stage_root);
        if self.drag.finish_sash().is_some() {
            self.document_dirty = true;
            true
        } else {
            false
        }
    }

    pub fn begin_pane_drag(
        &mut self,
        origin: DragOrigin,
        start_pos: LogicalPoint,
        window: &mut Window,
    ) {
        self.close_follow_popover(window);
        self.drag.begin_pane_or_tab(origin, start_pos);
        window.interaction.capture_pointer(self.stage_root);
    }

    pub fn update_pane_drag(
        &mut self,
        current_pos: LogicalPoint,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let pane_rects: Vec<(PaneId, LogicalRect)> = self
            .panes
            .iter()
            .filter_map(|(id, p)| {
                let geom = window.tree.geometry(p.chrome.container)?;
                Some((id.clone(), geom.world_rect))
            })
            .collect();
        let stage_origin = window
            .tree
            .geometry(self.stage_root)
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let preview = self
            .drag
            .update_pane_drag(current_pos, &pane_rects)
            .map(|t| t.preview_rect);
        let theme = host.current_theme(reactive);
        let mut ui = UiContext::new(window, theme);
        match preview {
            Some(rect) => self.drop_overlay.show(&mut ui, rect, stage_origin),
            None => self.drop_overlay.hide(&mut ui),
        }
    }

    pub fn cancel_pane_drag(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        window.interaction.release_pointer(self.stage_root);
        let theme = host.current_theme(reactive);
        let mut ui = UiContext::new(window, theme);
        self.drop_overlay.hide(&mut ui);
        self.drag.cancel_pane_drag()
    }

    pub fn finish_pane_drag(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        window.interaction.release_pointer(self.stage_root);
        let theme = host.current_theme(reactive);
        {
            let mut ui = UiContext::new(window, theme);
            self.drop_overlay.hide(&mut ui);
        }
        let Some((origin, target)) = self.drag.finish_pane_drag() else {
            return false;
        };
        match origin {
            DragOrigin::Pane(source_pane) => self.dock_pane(
                &source_pane,
                &target.target_pane,
                target.zone,
                window,
                reactive,
                host,
            ),
            DragOrigin::Tab { pane_id, tab_id } => {
                let mut env = StageEnv::new(window, reactive, registry, host);
                self.drag_tab_out_to_split(
                    &pane_id,
                    &tab_id,
                    &target.target_pane,
                    target.zone,
                    &mut env,
                    warm_cache,
                )
                .is_some()
            }
        }
    }

    pub fn show_drop_preview_for_showcase(
        &mut self,
        target_pane: &PaneId,
        zone: DockZone,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let Some(pane) = self.panes.get(target_pane) else {
            return;
        };
        let Some(geom) = window.tree.geometry(pane.chrome.container) else {
            return;
        };
        let stage_origin = window
            .tree
            .geometry(self.stage_root)
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let preview = crate::pane::drag::zone_preview_rect(geom.world_rect, zone);
        let theme = host.current_theme(reactive);
        let mut ui = UiContext::new(window, theme);
        self.drop_overlay.show(&mut ui, preview, stage_origin);
    }

    pub fn process_pending(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
        warm_cache: &mut WorkspaceWarmCache,
    ) {
        if std::mem::take(&mut self.gallery_needs_refresh) {
            let theme = host.current_theme(reactive);
            let mut ui = UiContext::new(window, theme);
            self.gallery.refresh_theme_or_locale(
                &mut ui,
                self.layout_root,
                registry,
                &host.language,
            );
        }

        let pointer_events: Vec<StagePointerEvent> =
            std::mem::take(&mut *self.pointer_events.borrow_mut());
        for ev in pointer_events {
            match ev {
                StagePointerEvent::SashDown { split_id, position } => {
                    self.begin_sash_drag(split_id, position, window);
                }
                StagePointerEvent::PointerMove(pos) => {
                    if self.drag.sash_drag.is_some() {
                        self.update_sash_drag(pos, window);
                    } else if self.drag.pane_drag.is_some() {
                        self.update_pane_drag(pos, window, reactive, host);
                    }
                }
                StagePointerEvent::PointerUp(pos) => {
                    if self.drag.sash_drag.is_some() {
                        self.update_sash_drag(pos, window);
                        self.finish_sash_drag(window);
                    } else if self.drag.pane_drag.is_some() {
                        self.update_pane_drag(pos, window, reactive, host);
                        self.finish_pane_drag(window, reactive, registry, host, warm_cache);
                    }
                }
                StagePointerEvent::PointerCancel | StagePointerEvent::Escape => {
                    if self.drag.sash_drag.is_some() {
                        self.cancel_sash_drag(window);
                    } else if self.drag.pane_drag.is_some() {
                        self.cancel_pane_drag(window, reactive, host);
                    } else if self.follow_popover.is_some() {
                        self.close_follow_popover(window);
                    } else if matches!(
                        self.gallery.phase(),
                        GalleryPhase::Open | GalleryPhase::Opening
                    ) {
                        let mut env = StageEnv::new(window, reactive, registry, host);
                        self.close_gallery(None, &mut env, warm_cache);
                    }
                }
            }
        }

        let actions: Vec<ChromeAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in actions {
            match action {
                ChromeAction::ActivateTab { pane_id, tab_id } => {
                    self.activate_tab(&pane_id, &tab_id, window, reactive, host);
                }
                ChromeAction::CloseTab { pane_id, tab_id } => {
                    self.close_tab(&pane_id, &tab_id, window, reactive, host, warm_cache);
                }
                ChromeAction::PinTab { pane_id, tab_id } => {
                    self.pin_tab(&pane_id, &tab_id, window, reactive, host);
                }
                ChromeAction::RequestAddTab { pane_id } => {
                    self.request_instrument_picker(
                        &pane_id,
                        None,
                        InstrumentPickerPurpose::AddTab,
                        window,
                        reactive,
                        host,
                    );
                }
                ChromeAction::RequestReplaceTab { pane_id, tab_id } => {
                    self.request_instrument_picker(
                        &pane_id,
                        Some(tab_id),
                        InstrumentPickerPurpose::ReplaceTab,
                        window,
                        reactive,
                        host,
                    );
                }
                ChromeAction::PickedInstrument {
                    pane_id,
                    tab_id,
                    purpose,
                    selection,
                } => match purpose {
                    InstrumentPickerPurpose::AddTab => {
                        self.add_tab(&pane_id, Some(selection), true, window, reactive, host);
                    }
                    InstrumentPickerPurpose::ReplaceTab => {
                        if let Some(tid) = tab_id {
                            self.replace_tab_selection(
                                &pane_id, &tid, selection, window, reactive, host,
                            );
                        }
                    }
                },
                ChromeAction::ToggleFollowPicker { pane_id } => {
                    self.open_follow_picker(&pane_id, window, reactive, host);
                }
                ChromeAction::SetFollowGroup { pane_id, group } => {
                    self.set_pane_follow_group(&pane_id, group, window, reactive, host);
                }
                ChromeAction::OpenGallery { pane_id } => {
                    let mut env = StageEnv::new(window, reactive, registry, host);
                    self.open_gallery(&pane_id, &mut env);
                }
                ChromeAction::SplitPane {
                    pane_id,
                    orientation,
                } => {
                    let mut env = StageEnv::new(window, reactive, registry, host);
                    self.split_pane(
                        &pane_id,
                        orientation,
                        SplitPlacement::After,
                        &mut env,
                        warm_cache,
                    );
                }
                ChromeAction::ToggleMaximize { pane_id } => {
                    self.toggle_maximize(&pane_id, window, reactive, host);
                }
                ChromeAction::ClosePane { pane_id } => {
                    self.close_pane(&pane_id, window, reactive, host, warm_cache);
                }
                ChromeAction::BeginPaneDrag { pane_id, start_pos } => {
                    self.begin_pane_drag(DragOrigin::Pane(pane_id), start_pos, window);
                }
                ChromeAction::BeginTabDrag {
                    pane_id,
                    tab_id,
                    start_pos,
                } => {
                    self.begin_pane_drag(DragOrigin::Tab { pane_id, tab_id }, start_pos, window);
                }
            }
        }

        let pane_ids: Vec<PaneId> = self.panes.keys().cloned().collect();
        for pid in pane_ids {
            let retry = self
                .panes
                .get(&pid)
                .is_some_and(|p| std::mem::replace(&mut *p.retry_requested.borrow_mut(), false));
            let mut outbox = WidgetOutbox::default();
            if let Some(pane) = self.panes.get_mut(&pid)
                && let Some(widget) = pane.widget.as_mut()
            {
                let theme = host.current_theme(reactive);
                let mut ctx = WidgetContext {
                    ui: UiContext::new(window, theme),
                    reactive,
                    host,
                    scope: pane.scope,
                    pane_id: pane.id.clone(),
                    instance_id: pane.instance_id,
                    surface: &mut pane.surface,
                    outbox: &mut outbox,
                };
                if retry {
                    widget.retry(&mut ctx);
                }
                widget.poll_async(&mut ctx);
            }
            self.handle_pane_outbox(&pid, outbox, window, reactive, host);
        }

        let gallery_actions = self.gallery.drain_actions();
        for action in gallery_actions {
            let remaining = {
                let theme = host.current_theme(reactive);
                let mut ui = UiContext::new(window, theme);
                self.gallery.handle_filter_action(
                    action,
                    &mut ui,
                    self.layout_root,
                    registry,
                    &host.language,
                )
            };
            if let Some(terminal_action) = remaining {
                match terminal_action {
                    GalleryAction::PickWidget(widget_id) => {
                        let mut env = StageEnv::new(window, reactive, registry, host);
                        self.close_gallery(Some(widget_id), &mut env, warm_cache);
                    }
                    GalleryAction::Cancel => {
                        let mut env = StageEnv::new(window, reactive, registry, host);
                        self.close_gallery(None, &mut env, warm_cache);
                    }
                    _ => {}
                }
            }
        }

        {
            let theme = host.current_theme(reactive);
            let mut ui = UiContext::new(window, theme);
            self.gallery
                .sync_open_view(&mut ui, self.layout_root, registry, &host.language);
        }

        if self.gallery.phase().is_animating() {
            let pane_container = self
                .gallery
                .active_pane()
                .and_then(|pid| self.panes.get(pid))
                .map(|p| p.chrome.container);
            let outcome = {
                let theme = host.current_theme(reactive);
                let mut ui = UiContext::new(window, theme);
                self.gallery
                    .tick_animation(&mut ui, self.hidden_park, pane_container)
            };
            if let GalleryTickOutcome::Closed(Some(pid)) = outcome {
                self.restore_pane_after_gallery(&pid, window, reactive, host);
            }
        }

        self.flush_follow_hub(window, reactive, host);
    }

    pub fn refresh_theme_or_locale(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        self.close_follow_popover(window);
        let stage_theme = host.current_theme(reactive);
        window.clear_color = stage_theme.palette.canvas;
        if let Some(canvas_parent) = window.tree.parent(self.stage_root)
            && canvas_parent != window.tree.root()
        {
            let _ = window.tree.set_visual_style(
                canvas_parent,
                Arc::new(stage_theme.surface_visual(SurfaceRole::Canvas)),
            );
        }
        let active_gallery_pane = self.gallery.active_pane().cloned();
        let gallery_animating = self.gallery.phase().is_animating();
        let pane_ids: Vec<PaneId> = self.panes.keys().cloned().collect();
        for pid in pane_ids {
            let mut outbox = WidgetOutbox::default();
            if let Some(pane) = self.panes.get_mut(&pid) {
                let theme = host.current_theme(reactive);
                let mut ui = UiContext::new(window, Arc::clone(&theme));
                pane.chrome.refresh_theme(&mut ui);
                if gallery_animating && active_gallery_pane.as_ref() == Some(&pid) {
                    pane.chrome.set_morph_surface(&mut ui, true);
                }
                pane.chrome.render_follow_badge(&mut ui);
                pane.surface.refresh_presentation(&mut ui, &host.language);
                if let Some(widget) = pane.widget.as_mut() {
                    if let Some(tabs) = widget.tab_headers(host) {
                        pane.chrome.render_tab_strip(&mut ui, &tabs);
                    } else {
                        let desc = widget.descriptor();
                        pane.chrome.render_title_header(
                            &mut ui,
                            desc.icon,
                            host.language.text(desc.display_name_key),
                        );
                    }
                    let mut ctx = WidgetContext {
                        ui,
                        reactive,
                        host,
                        scope: pane.scope,
                        pane_id: pane.id.clone(),
                        instance_id: pane.instance_id,
                        surface: &mut pane.surface,
                        outbox: &mut outbox,
                    };
                    widget.on_theme_or_locale(&mut ctx);
                } else {
                    pane.chrome.render_title_header(
                        &mut ui,
                        IconName::Terminal,
                        host.language.text("widget.empty.title"),
                    );
                    pane.chrome.render_empty_body(&mut ui, &host.language);
                }
            }
            self.handle_pane_outbox(&pid, outbox, window, reactive, host);
        }
        if self.gallery.phase().is_active() {
            self.gallery_needs_refresh = true;
        }
        self.rebuild_split_dom(window, reactive, host);
    }

    pub fn dehydrate_and_unmount(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> WorkspaceLayout {
        self.cancel_gallery_immediate(window, reactive, host);
        let snapshot = self.snapshot_layout();
        self.close_follow_popover(window);
        let ws_id = self.workspace_id.clone();
        for (pane_id, mut pane) in self.panes.drain() {
            if let Some(widget) = pane.widget.as_mut() {
                let mut outbox = WidgetOutbox::default();
                let theme = host.current_theme(reactive);
                let mut ctx = WidgetContext {
                    ui: UiContext::new(window, theme),
                    reactive,
                    host,
                    scope: pane.scope,
                    pane_id: pane.id.clone(),
                    instance_id: pane.instance_id,
                    surface: &mut pane.surface,
                    outbox: &mut outbox,
                };
                for (tab_id, payload) in widget.dehydrate(&mut ctx) {
                    let key = match tab_id {
                        Some(tid) => WarmKey::tab(ws_id.clone(), pane_id.clone(), tid),
                        None => WarmKey::pane(ws_id.clone(), pane_id.clone()),
                    };
                    warm_cache.store(key, payload);
                }
            }
            unmount_pane_runtime(&mut pane, window, reactive, host);
        }
        window.remove_node(self.stage_root);
        snapshot
    }

    fn request_instrument_picker(
        &mut self,
        pane_id: &PaneId,
        tab_id: Option<TabId>,
        purpose: InstrumentPickerPurpose,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let Some(pane) = self.panes.get(pane_id) else {
            return;
        };
        let Some(widget) = pane.widget.as_ref() else {
            return;
        };
        let Some(capability) = widget.descriptor().instrument_role.capability_spec() else {
            return;
        };
        let current = widget.active_selection();
        let has_opener = host.actions.open_instrument_picker.borrow().is_some();
        if !has_opener {
            if matches!(purpose, InstrumentPickerPurpose::AddTab) {
                let _ = self.add_tab(pane_id, None, true, window, reactive, host);
            }
            return;
        }
        let req = InstrumentPickerRequest {
            pane_id: pane_id.clone(),
            tab_id: tab_id.clone(),
            current,
            capability,
            purpose,
        };
        let actions = Rc::clone(&self.actions);
        let pid = pane_id.clone();
        let dispatcher = host.dispatcher.clone();
        let handle = host.open_instrument_picker(
            req,
            Box::new(move |selection| {
                actions.borrow_mut().push(ChromeAction::PickedInstrument {
                    pane_id: pid,
                    tab_id,
                    purpose,
                    selection,
                });
                dispatcher.wake();
            }),
        );
        if let Some(pane_mut) = self.panes.get_mut(pane_id) {
            pane_mut.active_picker = Some(handle);
        }
    }

    fn mount_pane_spec(
        &mut self,
        env: &mut StageEnv<'_>,
        spec: PaneSpec,
        warm_cache: &mut WorkspaceWarmCache,
        can_close: bool,
    ) {
        let scope = env.reactive.create_scope(None);
        let instance_id = WidgetInstanceId::next();
        let theme = env.host.current_theme(env.reactive);
        let mut chrome = {
            let mut ui = UiContext::new(env.window, Arc::clone(&theme));
            PaneChrome::mount(
                &mut ui,
                self.hidden_park,
                spec.id.clone(),
                Rc::clone(&self.actions),
                false,
                spec.follow_group,
                can_close,
            )
        };

        let retry_requested = Rc::new(RefCell::new(false));
        let mut surface = {
            let mut ui = UiContext::new(env.window, Arc::clone(&theme));
            let mut s = WidgetSurface::mount(&mut ui, chrome.body_slot);
            let flag = Rc::clone(&retry_requested);
            s.set_retry_handler(Some(Rc::new(move || {
                *flag.borrow_mut() = true;
            })));
            s
        };

        let widget_id_str = match &spec.content {
            PaneContentSpec::Empty => None,
            PaneContentSpec::Widget { widget_id, .. }
            | PaneContentSpec::TabbedWidget { widget_id, .. } => Some(widget_id.as_str()),
        };

        let mut outbox = WidgetOutbox::default();
        let widget = widget_id_str
            .and_then(|id_str| env.registry.get_by_str(id_str))
            .map(|reg| {
                let pane_warm =
                    warm_cache.take(&WarmKey::pane(self.workspace_id.clone(), spec.id.clone()));
                let mut tab_warm = AHashMap::new();
                if let PaneContentSpec::TabbedWidget { tabs, .. } = &spec.content {
                    for tab in tabs {
                        if let Some(payload) = warm_cache.take(&WarmKey::tab(
                            self.workspace_id.clone(),
                            spec.id.clone(),
                            tab.id.clone(),
                        )) {
                            tab_warm.insert(tab.id.clone(), payload);
                        }
                    }
                }
                let payload = MountPayload {
                    body_slot: surface.content_slot(),
                    toolbar_slot: chrome.toolbar_slot,
                    content: spec.content.clone(),
                    pane_warm,
                    tab_warm,
                    missing_policy: self.missing_tab_policy,
                };
                let mut ctx = WidgetContext {
                    ui: UiContext::new(env.window, Arc::clone(&theme)),
                    reactive: env.reactive,
                    host: env.host,
                    scope,
                    pane_id: spec.id.clone(),
                    instance_id,
                    surface: &mut surface,
                    outbox: &mut outbox,
                };
                reg.mount(payload, &mut ctx)
            });

        let supports_follow = widget
            .as_ref()
            .is_some_and(|w| w.descriptor().instrument_role.supports_follow());
        let effective_group = if supports_follow {
            spec.follow_group
        } else {
            None
        };

        {
            let mut ui = UiContext::new(env.window, theme);
            chrome.set_follow_state(&mut ui, supports_follow, effective_group);
            if let Some(w) = &widget {
                if let Some(tabs) = w.tab_headers(env.host) {
                    chrome.render_tab_strip(&mut ui, &tabs);
                } else {
                    let desc = w.descriptor();
                    chrome.render_title_header(
                        &mut ui,
                        desc.icon,
                        env.host.language.text(desc.display_name_key),
                    );
                }
            } else {
                chrome.render_title_header(
                    &mut ui,
                    IconName::Terminal,
                    env.host.language.text("widget.empty.title"),
                );
                chrome.render_empty_body(&mut ui, &env.host.language);
            }
        }

        let pane_id = spec.id.clone();
        self.panes.insert(
            pane_id.clone(),
            PaneRuntime {
                id: pane_id,
                chrome,
                surface,
                widget,
                scope,
                instance_id,
                follow_group: effective_group,
                active_picker: None,
                retry_requested,
            },
        );
    }

    fn handle_pane_outbox(
        &mut self,
        pane_id: &PaneId,
        outbox: WidgetOutbox,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        if outbox.config_dirty {
            self.document_dirty = true;
        }
        if outbox.tabs_dirty {
            self.document_dirty = true;
            if let Some(pane) = self.panes.get(pane_id)
                && let Some(widget) = pane.widget.as_ref()
                && let Some(tabs) = widget.tab_headers(host)
            {
                let theme = host.current_theme(reactive);
                let mut ui = UiContext::new(window, theme);
                pane.chrome.render_tab_strip(&mut ui, &tabs);
            }
        }
        if let Some(selection) = outbox.publish_follow
            && let Some(group) = self.panes.get(pane_id).and_then(|p| p.follow_group)
        {
            self.follow_hub
                .enqueue_publish(group, pane_id.clone(), selection);
        }
    }

    fn flush_follow_hub(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let broadcasts = self.follow_hub.drain_pending();
        if broadcasts.is_empty() {
            return;
        }
        for broadcast in broadcasts {
            let targets: Vec<PaneId> = self
                .panes
                .values()
                .filter(|p| p.follow_group == Some(broadcast.group) && p.id != broadcast.origin)
                .map(|p| p.id.clone())
                .collect();
            for target_id in targets {
                let mut outbox = WidgetOutbox::default();
                let outcome = {
                    let Some(pane) = self.panes.get_mut(&target_id) else {
                        continue;
                    };
                    let Some(widget) = pane.widget.as_mut() else {
                        continue;
                    };
                    let theme = host.current_theme(reactive);
                    let mut ctx = WidgetContext {
                        ui: UiContext::new(window, theme),
                        reactive,
                        host,
                        scope: pane.scope,
                        pane_id: pane.id.clone(),
                        instance_id: pane.instance_id,
                        surface: &mut pane.surface,
                        outbox: &mut outbox,
                    };
                    widget.on_follow_instrument(&broadcast.selection, &mut ctx)
                };
                outbox.publish_follow = None;
                if matches!(
                    outcome,
                    FollowOutcome::Accepted | FollowOutcome::Highlighted
                ) {
                    self.handle_pane_outbox(&target_id, outbox, window, reactive, host);
                }
            }
        }
    }

    fn sync_close_buttons(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let can_close = self.tree.is_split();
        let theme = host.current_theme(reactive);
        let mut ui = UiContext::new(window, theme);
        for pane in self.panes.values_mut() {
            pane.chrome.set_can_close(&mut ui, can_close);
        }
    }

    fn apply_split_ratio(
        &mut self,
        split_id: SplitId,
        ratio: SplitRatio,
        window: &mut Window,
    ) -> bool {
        if !self.tree.set_ratio(split_id, ratio) {
            return false;
        }
        if let Some(nodes) = self.split_containers.get(&split_id) {
            let r = ratio.get();
            if let Some(old_head) = window.tree.layout_style(nodes.head_slot) {
                let mut next = (**old_head).clone();
                next.taffy.flex_grow = r;
                let _ = window
                    .tree
                    .set_layout_style(nodes.head_slot, Arc::new(next));
            }
            if let Some(old_tail) = window.tree.layout_style(nodes.tail_slot) {
                let mut next = (**old_tail).clone();
                next.taffy.flex_grow = 1.0 - r;
                let _ = window
                    .tree
                    .set_layout_style(nodes.tail_slot, Arc::new(next));
            }
            window.mark_scene_dirty();
        }
        true
    }

    fn rebuild_split_dom(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let active_gallery_pane = self.gallery.active_pane().cloned();
        let morph_pane_layer = self.gallery.morph_pane_layer();
        for (pid, pane) in &self.panes {
            let hoisted_in_morph = active_gallery_pane.as_ref() == Some(pid)
                && window.tree.parent(pane.chrome.container) == Some(morph_pane_layer);
            if !hoisted_in_morph {
                let _ = window
                    .tree
                    .reparent(pane.chrome.container, self.hidden_park);
            }
        }
        let theme = host.current_theme(reactive);
        {
            let mut ui = UiContext::new(window, Arc::clone(&theme));
            clear_children(&mut ui, self.layout_root);
        }
        self.split_containers.clear();

        if let Some(max_id) = &self.maximized
            && let Some(pane) = self.panes.get(max_id)
        {
            if active_gallery_pane.as_ref() == Some(max_id) {
                let mut ui = UiContext::new(window, theme);
                self.gallery
                    .mount_placeholder_well(&mut ui, self.layout_root);
            } else {
                let _ = window
                    .tree
                    .reparent(pane.chrome.container, self.layout_root);
            }
            window.mark_scene_dirty();
            return;
        }

        let pane_mins: AHashMap<PaneId, LogicalSize> = self
            .panes
            .iter()
            .map(|(id, p)| (id.clone(), p.min_size()))
            .collect();
        let root_clone = self.tree.root().clone();
        let mut ui = UiContext::new(window, theme);
        self.mount_split_node(&mut ui, self.layout_root, &root_clone, &pane_mins);
        ui.window.mark_scene_dirty();
    }

    fn mount_split_node(
        &mut self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        node: &SplitNode,
        pane_mins: &AHashMap<PaneId, LogicalSize>,
    ) {
        match node {
            SplitNode::Leaf { pane_id } => {
                if self.gallery.active_pane() == Some(pane_id) {
                    self.gallery.mount_placeholder_well(ctx, parent);
                } else if let Some(pane) = self.panes.get(pane_id) {
                    let _ = ctx.window.tree.reparent(pane.chrome.container, parent);
                }
            }
            SplitNode::Split {
                id,
                orientation,
                ratio,
                head,
                tail,
            } => {
                let min_lookup = |pid: &PaneId| {
                    pane_mins.get(pid).copied().unwrap_or_else(|| {
                        LogicalSize::new(px(DEFAULT_PANE_MIN_WIDTH), px(DEFAULT_PANE_MIN_HEIGHT))
                    })
                };
                let head_min = head.min_size(&min_lookup, SASH_THICKNESS_PX);
                let tail_min = tail.min_size(&min_lookup, SASH_THICKNESS_PX);
                let r = ratio.get();

                let container_layout = match orientation {
                    SplitOrientation::Horizontal => LayoutStyle::default()
                        .row()
                        .fill()
                        .min_size(px(0.0), px(0.0)),
                    SplitOrientation::Vertical => LayoutStyle::default()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0)),
                };
                let container = ctx.mount_box(parent, container_layout, VisualStyle::default());

                let (head_layout, sash_layout, tail_layout, hairline_layout, cursor) =
                    match orientation {
                        SplitOrientation::Horizontal => (
                            LayoutStyle::default()
                                .column()
                                .height_percent(1.0)
                                .flex_grow(r)
                                .flex_basis(px(0.0))
                                .min_size(head_min.width, head_min.height)
                                .overflow_hidden(),
                            LayoutStyle::default()
                                .width(px(SASH_THICKNESS_PX))
                                .height_percent(1.0)
                                .align_center()
                                .justify_center()
                                .flex_shrink(0.0),
                            LayoutStyle::default()
                                .column()
                                .height_percent(1.0)
                                .flex_grow(1.0 - r)
                                .flex_basis(px(0.0))
                                .min_size(tail_min.width, tail_min.height)
                                .overflow_hidden(),
                            LayoutStyle::default().width(px(1.0)).height_percent(1.0),
                            Cursor::ResizeEw,
                        ),
                        SplitOrientation::Vertical => (
                            LayoutStyle::default()
                                .column()
                                .width_percent(1.0)
                                .flex_grow(r)
                                .flex_basis(px(0.0))
                                .min_size(head_min.width, head_min.height)
                                .overflow_hidden(),
                            LayoutStyle::default()
                                .width_percent(1.0)
                                .height(px(SASH_THICKNESS_PX))
                                .align_center()
                                .justify_center()
                                .flex_shrink(0.0),
                            LayoutStyle::default()
                                .column()
                                .width_percent(1.0)
                                .flex_grow(1.0 - r)
                                .flex_basis(px(0.0))
                                .min_size(tail_min.width, tail_min.height)
                                .overflow_hidden(),
                            LayoutStyle::default().width_percent(1.0).height(px(1.0)),
                            Cursor::ResizeNs,
                        ),
                    };

                let head_slot = ctx.mount_box(container, head_layout, VisualStyle::default());
                let sash = ctx.mount_box(container, sash_layout, VisualStyle::default());
                ctx.set_cursor(sash, cursor);
                ctx.set_a11y(
                    sash,
                    accesskit::Role::Splitter,
                    SmolStr::new_static("pane splitter"),
                    None,
                );
                let divider = ctx.theme.palette.divider;
                ctx.mount_box(
                    sash,
                    hairline_layout,
                    VisualStyle::default().with_background(divider),
                );
                wire_sash_pointer_down(ctx.window, sash, *id, Rc::clone(&self.pointer_events));
                let tail_slot = ctx.mount_box(container, tail_layout, VisualStyle::default());

                self.split_containers.insert(
                    *id,
                    SplitContainerNodes {
                        container,
                        head_slot,
                        sash,
                        tail_slot,
                    },
                );

                self.mount_split_node(ctx, head_slot, head, pane_mins);
                self.mount_split_node(ctx, tail_slot, tail, pane_mins);
            }
        }
    }
}

fn unmount_pane_runtime(
    pane: &mut PaneRuntime,
    window: &mut Window,
    reactive: &mut ReactiveRuntime,
    host: &WidgetHost,
) {
    pane.active_picker.take();
    if let Some(mut widget) = pane.widget.take() {
        let mut outbox = WidgetOutbox::default();
        let theme = host.current_theme(reactive);
        let mut ctx = WidgetContext {
            ui: UiContext::new(window, theme),
            reactive,
            host,
            scope: pane.scope,
            pane_id: pane.id.clone(),
            instance_id: pane.instance_id,
            surface: &mut pane.surface,
            outbox: &mut outbox,
        };
        widget.unmount(&mut ctx);
    }
    window.remove_node(pane.chrome.container);
    let _ = reactive.dispose_scope(pane.scope);
}

fn wire_sash_pointer_down(
    window: &mut Window,
    sash: NodeId,
    split_id: SplitId,
    queue: PointerEventQueue,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui_core::interaction::DispatchedEvent| {
            if let RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                ..
            } = ev.event
            {
                queue
                    .borrow_mut()
                    .push(StagePointerEvent::SashDown { split_id, position });
                return Propagation::Stop;
            }
            Propagation::Continue
        },
    ));
    let h1 = Rc::clone(&handler);
    window
        .interaction
        .on_event(sash, EventPhase::Target, move |ev| (h1.borrow_mut())(ev));
    window
        .interaction
        .on_event(sash, EventPhase::Bubble, move |ev| {
            (handler.borrow_mut())(ev)
        });
}

fn wire_stage_pointer_events(window: &mut Window, stage_root: NodeId, queue: PointerEventQueue) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui_core::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerMove { position, .. } => {
                queue
                    .borrow_mut()
                    .push(StagePointerEvent::PointerMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerUp { position, .. } => {
                queue
                    .borrow_mut()
                    .push(StagePointerEvent::PointerUp(position));
                Propagation::Continue
            }
            RoutedEvent::PointerCancel => {
                queue.borrow_mut().push(StagePointerEvent::PointerCancel);
                Propagation::Continue
            }
            RoutedEvent::KeyDown {
                key: KeyCode::Escape,
                ..
            } => {
                queue.borrow_mut().push(StagePointerEvent::Escape);
                Propagation::Continue
            }
            _ => Propagation::Continue,
        },
    ));
    let h1 = Rc::clone(&handler);
    window
        .interaction
        .on_event(stage_root, EventPhase::Target, move |ev| {
            (h1.borrow_mut())(ev)
        });
    let h2 = Rc::clone(&handler);
    window
        .interaction
        .on_event(stage_root, EventPhase::Capture, move |ev| {
            (h2.borrow_mut())(ev)
        });
    window
        .interaction
        .on_event(stage_root, EventPhase::Bubble, move |ev| {
            (handler.borrow_mut())(ev)
        });
}

pub type WorkspaceSaveCallback = Box<dyn FnMut(WorkspacesDocument)>;

pub struct WorkspaceManager {
    parent: NodeId,
    entries: Vec<WorkspaceEntry>,
    active_id: WorkspaceId,
    active_stage: WorkspaceStage,
    warm_cache: WorkspaceWarmCache,
    missing_tab_policy: FollowMissingTabPolicy,
    on_save: Option<WorkspaceSaveCallback>,
}

impl WorkspaceManager {
    pub fn mount(
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        parent: NodeId,
        mut document: WorkspacesDocument,
        registry: &WidgetRegistry,
        host: &WidgetHost,
        missing_tab_policy: FollowMissingTabPolicy,
    ) -> Self {
        if document.entries.is_empty() {
            document = WorkspacesDocument::single_default("Workspace 1");
        }
        let active_id = document
            .active
            .clone()
            .filter(|id| document.entries.iter().any(|e| &e.id == id))
            .unwrap_or_else(|| document.entries[0].id.clone());
        let active_layout = document
            .entries
            .iter()
            .find(|e| e.id == active_id)
            .map(|e| e.layout.clone())
            .unwrap_or_else(WorkspaceLayout::single_empty_pane);
        let mut warm_cache = WorkspaceWarmCache::default();
        let mut env = StageEnv::new(window, reactive, registry, host);
        let active_stage = WorkspaceStage::mount(
            &mut env,
            parent,
            active_id.clone(),
            &active_layout,
            &mut warm_cache,
            missing_tab_policy,
        );
        Self {
            parent,
            entries: document.entries,
            active_id,
            active_stage,
            warm_cache,
            missing_tab_policy,
            on_save: None,
        }
    }

    pub fn set_on_save(&mut self, callback: impl FnMut(WorkspacesDocument) + 'static) {
        self.on_save = Some(Box::new(callback));
    }

    pub const fn active_id(&self) -> &WorkspaceId {
        &self.active_id
    }

    pub fn entries(&self) -> &[WorkspaceEntry] {
        &self.entries
    }

    pub const fn stage(&self) -> &WorkspaceStage {
        &self.active_stage
    }

    pub fn stage_mut(&mut self) -> &mut WorkspaceStage {
        &mut self.active_stage
    }

    pub const fn warm_cache(&self) -> &WorkspaceWarmCache {
        &self.warm_cache
    }

    pub fn warm_cache_mut(&mut self) -> &mut WorkspaceWarmCache {
        &mut self.warm_cache
    }

    pub fn snapshot_document(&mut self) -> WorkspacesDocument {
        let active_layout = self.active_stage.snapshot_layout();
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == self.active_id) {
            entry.layout = active_layout;
        }
        WorkspacesDocument {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            entries: self.entries.clone(),
            active: Some(self.active_id.clone()),
        }
    }

    pub fn add_workspace(
        &mut self,
        name: impl Into<SmolStr>,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
    ) -> Result<WorkspaceId, app_config::workspace::WorkspaceNameError> {
        let name = app_config::workspace::validate_workspace_name(name.into().as_str())?;
        if self.entries.iter().any(|e| e.name == name) {
            return Err(app_config::workspace::WorkspaceNameError::Taken);
        }
        let entry = WorkspaceEntry::new_empty(name);
        let new_id = entry.id.clone();
        self.entries.push(entry);
        self.switch_workspace(&new_id, window, reactive, registry, host);
        Ok(new_id)
    }

    pub fn rename_workspace(
        &mut self,
        id: &WorkspaceId,
        new_name: &str,
    ) -> Result<bool, app_config::workspace::WorkspaceNameError> {
        let validated = app_config::workspace::validate_workspace_name(new_name)?;
        if self
            .entries
            .iter()
            .any(|e| e.name == validated && &e.id != id)
        {
            return Err(app_config::workspace::WorkspaceNameError::Taken);
        }
        let Some(entry) = self.entries.iter_mut().find(|e| &e.id == id) else {
            return Ok(false);
        };
        if entry.name == validated {
            return Ok(false);
        }
        entry.name = validated;
        self.emit_save();
        Ok(true)
    }

    pub fn delete_workspace(
        &mut self,
        id: &WorkspaceId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
    ) -> bool {
        if self.entries.len() <= 1 {
            return false;
        }
        let Some(pos) = self.entries.iter().position(|e| &e.id == id) else {
            return false;
        };
        let deleting_active = &self.active_id == id;
        if deleting_active {
            let next_idx = if pos > 0 { pos - 1 } else { 1 };
            let next_id = self.entries[next_idx].id.clone();
            self.switch_workspace(&next_id, window, reactive, registry, host);
        }
        self.entries.retain(|e| &e.id != id);
        self.warm_cache.remove_workspace(id);
        self.emit_save();
        true
    }

    pub fn switch_workspace(
        &mut self,
        target_id: &WorkspaceId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
    ) -> bool {
        if target_id == &self.active_id {
            return false;
        }
        let Some(target_layout) = self
            .entries
            .iter()
            .find(|e| &e.id == target_id)
            .map(|e| e.layout.clone())
        else {
            return false;
        };

        let old_id = self.active_id.clone();
        let old_snapshot =
            self.active_stage
                .dehydrate_and_unmount(window, reactive, host, &mut self.warm_cache);
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == old_id) {
            entry.layout = old_snapshot;
        }
        self.active_id = target_id.clone();
        let mut env = StageEnv::new(window, reactive, registry, host);
        self.active_stage = WorkspaceStage::mount(
            &mut env,
            self.parent,
            target_id.clone(),
            &target_layout,
            &mut self.warm_cache,
            self.missing_tab_policy,
        );
        self.emit_save();
        true
    }

    pub fn tick_pending(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
    ) {
        self.active_stage
            .process_pending(window, reactive, registry, host, &mut self.warm_cache);
        if self.active_stage.take_document_dirty() {
            self.emit_save();
        }
    }

    pub fn refresh_theme_or_locale(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        self.active_stage
            .refresh_theme_or_locale(window, reactive, host);
    }

    pub fn split_pane(
        &mut self,
        target: &PaneId,
        orientation: SplitOrientation,
        placement: SplitPlacement,
        env: &mut StageEnv<'_>,
    ) -> Option<PaneId> {
        let id = self.active_stage.split_pane(
            target,
            orientation,
            placement,
            env,
            &mut self.warm_cache,
        )?;
        if self.active_stage.take_document_dirty() {
            self.emit_save();
        }
        Some(id)
    }

    pub fn gallery_phase(&self) -> GalleryPhase {
        self.active_stage.gallery_phase()
    }

    pub fn gallery_state(&self, registry: &WidgetRegistry) -> GalleryStateSnapshot {
        self.active_stage.gallery_state(registry)
    }

    pub fn open_gallery(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
    ) -> bool {
        let mut env = StageEnv::new(window, reactive, registry, host);
        self.active_stage.open_gallery(pane_id, &mut env)
    }

    pub fn close_gallery(
        &mut self,
        selected_widget: Option<WidgetId>,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
    ) -> bool {
        let mut env = StageEnv::new(window, reactive, registry, host);
        let ok = self
            .active_stage
            .close_gallery(selected_widget, &mut env, &mut self.warm_cache);
        if ok && self.active_stage.take_document_dirty() {
            self.emit_save();
        }
        ok
    }

    pub fn set_pane_widget(
        &mut self,
        pane_id: &PaneId,
        widget_id: &WidgetId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
    ) -> bool {
        let mut env = StageEnv::new(window, reactive, registry, host);
        let ok =
            self.active_stage
                .set_pane_widget(pane_id, widget_id, &mut env, &mut self.warm_cache);
        if ok && self.active_stage.take_document_dirty() {
            self.emit_save();
        }
        ok
    }

    pub fn close_pane(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        let ok =
            self.active_stage
                .close_pane(pane_id, window, reactive, host, &mut self.warm_cache);
        if ok && self.active_stage.take_document_dirty() {
            self.emit_save();
        }
        ok
    }

    pub fn drag_tab_out_to_split(
        &mut self,
        source_pane: &PaneId,
        tab_id: &TabId,
        target_pane: &PaneId,
        zone: DockZone,
        env: &mut StageEnv<'_>,
    ) -> Option<PaneId> {
        let id = self.active_stage.drag_tab_out_to_split(
            source_pane,
            tab_id,
            target_pane,
            zone,
            env,
            &mut self.warm_cache,
        )?;
        if self.active_stage.take_document_dirty() {
            self.emit_save();
        }
        Some(id)
    }

    fn emit_save(&mut self) {
        if self.on_save.is_none() {
            return;
        }
        let doc = self.snapshot_document();
        if let Some(cb) = self.on_save.as_mut() {
            cb(doc);
        }
    }
}
