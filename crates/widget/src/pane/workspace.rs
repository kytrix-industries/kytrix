use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use market_model::venue::VenueMask;
use smol_str::SmolStr;
use ui::{
    app::Window,
    event::{KeyCode, Modifiers, PointerButton},
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    reactive::{ReactiveRuntime, ScopeId},
    style::{
        Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, StateStyleTarget,
        VisualStyle,
    },
    tree::NodeId,
};

use crate::{
    contract::{
        DetachDragRequest, DetachDragSink, DetachMode, DetachPreview, ErasedWidget, WidgetContext,
        WidgetOutbox,
    },
    descriptor::{DEFAULT_PANE_MIN_HEIGHT, DEFAULT_PANE_MIN_WIDTH},
    follow::{FollowMissingTabPolicy, FollowOutcome, InstrumentFollowHub},
    identity::{SplitId, WidgetId, WidgetInstanceId},
    pane::{
        chrome::{
            ChromeAction, ChromeActionQueue, PaneChrome, PaneChromeNodes,
            mount_follow_picker_popover, mount_split_menu_popover,
        },
        drag::{
            CachedDropPane, DragOrigin, DropPreviewOverlay, FloatingDragOverlay,
            PaneDragController, PaneDragPhase, PaneDragStateSnapshot, PaneFlightAnim,
        },
        gallery::{
            state::{GalleryAction, GalleryPhase, GalleryStateSnapshot},
            transform::{GalleryOpenParams, GalleryOverlay, GalleryTickOutcome},
        },
        lifecycle::{
            ClosingPane, ClosingPhaseState, EnteringPane, EnteringPhaseState, LifecycleSplitAnim,
            PaneLifecycleSnapshot, PaneLifecycleState, SPLIT_ENTER_REVEAL_THRESHOLD_T,
            SplitAnimKind, SplitFlexAnim, SplitFlexSpec, clear_pane_transition_motion,
            find_ready_collapses, handles_finished, start_pane_enter_motion,
            start_pane_exit_motion,
        },
        sash_resize::{
            SashDragOutcome, SashDragSession, SashResizeOverlay, SashResizeOverlayNodes,
            SashResizeStateSnapshot, SashSnapStop,
        },
        tree::{DockZone, ParentSplitInfo, SplitNode, SplitPlacement, SplitSide, SplitTree},
    },
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspaceNameError, WorkspacesDocument, validate_workspace_name,
    },
    registry::{MountPayload, WidgetRegistry},
    services::{WidgetDefaultsStore, WidgetHost},
    status::{WidgetSurface, clear_children},
    warm_cache::{WarmKey, WorkspaceWarmCache},
};

pub const SASH_THICKNESS_PX: f32 = 4.0;
const SASH_HOVER_OPACITY: f32 = 0.60;

#[derive(Clone, Debug)]
enum StagePointerEvent {
    SashDown {
        split_id: SplitId,
        position: LogicalPoint,
        modifiers: Modifiers,
    },
    PointerMove {
        position: LogicalPoint,
        modifiers: Modifiers,
    },
    PointerUp {
        position: LogicalPoint,
        modifiers: Modifiers,
    },
    ShiftModifierChanged(bool),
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
    retry_requested: Rc<RefCell<bool>>,
    action_requested: Rc<RefCell<Vec<u16>>>,
}

impl PaneRuntime {
    fn supports_follow(&self) -> bool {
        self.widget
            .as_ref()
            .is_some_and(|w| w.descriptor().instrument_role.supports_follow())
    }

    fn accepts_follow(&self) -> bool {
        self.widget
            .as_ref()
            .is_some_and(|w| w.descriptor().instrument_role.accepts_follow())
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

#[derive(Default)]
struct ActiveDragState {
    phase: PaneDragPhase,
    hoisted_pane: Option<PaneId>,
    hoisted_target_slot: Option<NodeId>,
    original_tree: Option<SplitTree>,
    original_parent: Option<ParentSplitInfo>,
    split_anim: Option<SplitFlexAnim>,
    flight_anim: Option<PaneFlightAnim>,
    cached_pane_rects: Vec<(PaneId, LogicalRect)>,
    cached_drop_panes: Vec<CachedDropPane>,
    pane_rects_dirty: bool,
    last_layout_rect: LogicalRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanePopoverKind {
    FollowPicker,
    SplitMenu,
}

struct ActivePanePopover {
    pane_id: PaneId,
    kind: PanePopoverKind,
    root: NodeId,
    popup_id: PopupId,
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
    detach_requests: DetachDragSink,
    drag: PaneDragController,
    drag_state: ActiveDragState,
    lifecycle: PaneLifecycleState<PaneRuntime>,
    drop_overlay: DropPreviewOverlay,
    floating_drag: FloatingDragOverlay,
    sash_resize_overlay: SashResizeOverlay,
    gallery: GalleryOverlay,
    gallery_needs_refresh: bool,
    active_popover: Option<ActivePanePopover>,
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
                .min_size(px(0.0), px(0.0))
                .relative(),
            VisualStyle::default(),
        );
        let layout_root = ui.mount_box(
            stage_root,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0)),
            VisualStyle::default(),
        );
        let hidden_park = ui.mount_box(
            stage_root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let drop_overlay = DropPreviewOverlay::mount(&mut ui, stage_root);
        let floating_drag = FloatingDragOverlay::mount(&mut ui, stage_root);
        let sash_resize_overlay =
            SashResizeOverlay::mount(&mut ui, stage_root, hidden_park, &env.host.language);
        let gallery = GalleryOverlay::mount(&mut ui, stage_root);

        let pointer_events: PointerEventQueue = Rc::new(RefCell::new(Vec::new()));
        wire_stage_pointer_events(ui.window, stage_root, Rc::clone(&pointer_events));

        let (tree, pane_specs) = SplitTree::from_layout(layout);
        let actions: ChromeActionQueue = Rc::new(RefCell::new(Vec::new()));
        let detach_requests: DetachDragSink = Rc::new(RefCell::new(Vec::new()));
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
            detach_requests,
            drag: PaneDragController::default(),
            drag_state: ActiveDragState::default(),
            lifecycle: PaneLifecycleState::default(),
            drop_overlay,
            floating_drag,
            sash_resize_overlay,
            gallery,
            gallery_needs_refresh: false,
            active_popover: None,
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

    pub fn is_dragging(&self) -> bool {
        self.drag.is_dragging() || self.drag_state.phase.is_dragging()
    }

    pub const fn is_drag_visual_active(&self) -> bool {
        self.drag_state.phase.is_visual_active()
    }

    pub fn is_animating(&self, window: &Window) -> bool {
        self.gallery.phase().is_animating()
            || self.lifecycle.is_animating()
            || self.drag_state.split_anim.is_some()
            || self
                .drag_state
                .flight_anim
                .as_ref()
                .is_some_and(|f| !f.is_morph_finished())
            || self.drag_state.phase.is_settling()
            || self.drop_overlay.is_animating(window)
            || self.floating_drag.is_host_animating(window)
            || self.sash_resize_overlay.is_animating(window)
    }

    pub fn lifecycle_state(&self) -> PaneLifecycleSnapshot {
        self.lifecycle.snapshot()
    }

    pub fn drag_state(&self, window: &Window) -> PaneDragStateSnapshot {
        let stage_origin = window
            .node_geometry(self.stage_root)
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let split_reflow_progress = self
            .drag_state
            .split_anim
            .map(|a| a.current_t())
            .or_else(|| (self.drag_state.phase == PaneDragPhase::DraggingPane).then_some(1.0));
        PaneDragStateSnapshot {
            phase: self.drag_state.phase,
            floating_rect: self.floating_drag.current_world_rect(window, stage_origin),
            floating_opacity: self.floating_drag.current_opacity(window),
            preview_pane: self.drop_overlay.active_pane().cloned(),
            preview_zone: self.drop_overlay.active_zone(),
            preview_rect: self.drop_overlay.current_rect(window),
            preview_opacity: self.drop_overlay.current_opacity(window),
            split_reflow_progress,
            is_animating: self.is_animating(window),
        }
    }

    pub const fn drop_preview_node(&self) -> NodeId {
        self.drop_overlay.node()
    }

    pub const fn floating_pane_host_node(&self) -> NodeId {
        self.floating_drag.pane_host()
    }

    pub const fn floating_tab_host_node(&self) -> NodeId {
        self.floating_drag.tab_host()
    }

    pub fn gallery_state(&self, registry: &WidgetRegistry) -> GalleryStateSnapshot {
        self.gallery.snapshot(registry)
    }

    pub fn sash_resize_state(&self, window: &Window) -> SashResizeStateSnapshot {
        self.sash_resize_overlay.snapshot(window)
    }

    pub const fn sash_resize_overlay_nodes(&self) -> SashResizeOverlayNodes {
        self.sash_resize_overlay.nodes()
    }

    pub fn open_gallery(&mut self, pane_id: &PaneId, env: &mut StageEnv<'_>) -> bool {
        self.finalize_drag_immediate(env.window, env.reactive, env.host);
        self.finalize_lifecycle_immediate(env.window, env.reactive, env.host);
        if self.gallery.phase().is_active() || !self.panes.contains_key(pane_id) {
            return false;
        }
        self.close_active_popover_immediate(env.window, env.reactive, env.host);
        let stage_origin = env
            .window
            .node_geometry(self.stage_root)
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let layout_size = env
            .window
            .node_geometry(self.layout_root)
            .map(|g| g.world_rect.size)
            .filter(|s| s.width.value() > 1.0 && s.height.value() > 1.0)
            .unwrap_or(env.window.viewport());
        let (pane_container, current_widget, start_rect) = {
            let Some(pane) = self.panes.get(pane_id) else {
                return false;
            };
            let container = pane.chrome.container;
            let current = pane.widget.as_ref().map(|w| w.descriptor().id);
            let rect = env
                .window
                .node_geometry(container)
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
            .reparent(pane_container, self.gallery.morph_pane_layer());

        if env.window.reduce_motion() {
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
            if ui.window.reduce_motion() {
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
        self.tree
            .pane_ids_filtered(&|id| self.panes.contains_key(id))
    }

    pub fn pane_count(&self) -> usize {
        self.panes.len()
    }

    pub fn pane_container(&self, pane_id: &PaneId) -> Option<NodeId> {
        self.panes.get(pane_id).map(|p| p.chrome.container)
    }

    pub fn closing_pane_container(&self, pane_id: &PaneId) -> Option<NodeId> {
        self.lifecycle
            .closing
            .get(pane_id)
            .and_then(|c| c.runtime.as_ref())
            .map(|p| p.chrome.container)
    }

    pub fn pane_chrome_nodes(&self, pane_id: &PaneId) -> Option<PaneChromeNodes> {
        self.panes.get(pane_id).map(|p| p.chrome.nodes())
    }

    pub fn active_popover_root(&self) -> Option<NodeId> {
        self.active_popover.as_ref().map(|p| p.root)
    }

    pub const fn hidden_park_node(&self) -> NodeId {
        self.hidden_park
    }

    pub fn sash_node(&self, split_id: SplitId) -> Option<NodeId> {
        self.split_containers.get(&split_id).map(|n| n.sash)
    }

    pub fn pane_follow_group(&self, pane_id: &PaneId) -> Option<FollowGroup> {
        self.panes.get(pane_id).and_then(|p| p.follow_group)
    }

    pub fn referenced_venues(&self) -> VenueMask {
        let mut mask = VenueMask::EMPTY;
        for pane in self.panes.values() {
            if let Some(widget) = &pane.widget {
                mask |= widget.referenced_venues();
            }
        }
        mask
    }

    pub fn trigger_surface_action(&self, pane_id: &PaneId, action_id: u16) -> bool {
        let Some(pane) = self.panes.get(pane_id) else {
            return false;
        };
        pane.action_requested.borrow_mut().push(action_id);
        true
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
        self.tree
            .to_layout_filtered(&|id| self.panes.contains_key(id), &|pane_id| {
                self.panes
                    .get(pane_id)
                    .map(PaneRuntime::snapshot)
                    .unwrap_or_else(|| PaneSpec {
                        id: pane_id.clone(),
                        content: PaneContentSpec::Empty,
                        follow_group: None,
                    })
            })
            .unwrap_or_else(WorkspaceLayout::single_empty_pane)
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
                missing_tab_policy: self.missing_tab_policy,
                detach_sink: Rc::clone(&self.detach_requests),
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
        self.finalize_drag_immediate(env.window, env.reactive, env.host);
        self.cancel_gallery_immediate(env.window, env.reactive, env.host);
        self.close_active_popover_immediate(env.window, env.reactive, env.host);
        let new_spec = PaneSpec::empty();
        self.complete_new_pane_split(target, orientation, placement, new_spec, env, warm_cache)
    }

    pub fn close_pane(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        self.finalize_drag_immediate(window, reactive, host);
        self.cancel_gallery_immediate(window, reactive, host);
        self.close_active_popover_immediate(window, reactive, host);
        if !self.panes.contains_key(pane_id) || self.panes.len() <= 1 {
            return false;
        }
        let was_maximized = self.maximized.is_some();
        if was_maximized {
            self.finalize_lifecycle_immediate(window, reactive, host);
            self.maximized = None;
            let theme = host.current_theme(reactive);
            let mut ui = UiContext::new(window, theme);
            for pane in self.panes.values_mut() {
                pane.chrome.set_maximized(&mut ui, &host.language, false);
            }
            if !self.tree.remove_pane(pane_id) {
                return false;
            }
            if let Some(mut pane) = self.panes.remove(pane_id) {
                unmount_pane_runtime(&mut pane, window, reactive, host);
            }
            warm_cache.remove_pane(&self.workspace_id, pane_id);
            self.sync_close_buttons(window, reactive, host);
            self.rebuild_split_dom(window, reactive, host);
            self.document_dirty = true;
            return true;
        }

        let Some(mut pane) = self.panes.remove(pane_id) else {
            return false;
        };
        warm_cache.remove_pane(&self.workspace_id, pane_id);
        self.sync_close_buttons(window, reactive, host);
        self.document_dirty = true;

        if window.reduce_motion() {
            self.lifecycle.entering.remove(pane_id);
            unmount_pane_runtime(&mut pane, window, reactive, host);
            self.lifecycle.closing.insert(
                pane_id.clone(),
                ClosingPane {
                    runtime: None,
                    phase: ClosingPhaseState::FadedOut,
                },
            );
            self.reconcile_ready_collapses(window, reactive, host);
            return true;
        }

        let entering = self.lifecycle.entering.remove(pane_id);
        if matches!(
            entering,
            Some(EnteringPane {
                phase: EnteringPhaseState::WaitingForSpace { .. }
            })
        ) {
            unmount_pane_runtime(&mut pane, window, reactive, host);
            self.lifecycle.closing.insert(
                pane_id.clone(),
                ClosingPane {
                    runtime: None,
                    phase: ClosingPhaseState::FadedOut,
                },
            );
            self.reconcile_ready_collapses(window, reactive, host);
            return true;
        }

        if let Some(parent_info) = self.tree.parent_split_of(pane_id) {
            self.lifecycle.split_anims.remove(&parent_info.split_id);
        }

        let _ = window.set_inherited_patch(
            pane.chrome.container,
            InheritedPatch {
                pointer_events: InheritValue::Value(false),
                ..Default::default()
            },
        );
        let theme = host.current_theme(reactive);
        {
            let mut ui = UiContext::new(window, theme);
            pane.chrome.set_transition_surface(&mut ui, true);
        }
        let handles = start_pane_exit_motion(window, pane.chrome.container);
        self.lifecycle.closing.insert(
            pane_id.clone(),
            ClosingPane {
                runtime: Some(pane),
                phase: ClosingPhaseState::FadingOut { handles },
            },
        );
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
        self.finalize_lifecycle_immediate(window, reactive, host);
        self.close_active_popover_immediate(window, reactive, host);
        if self.maximized.is_some() {
            self.maximized = None;
            let theme = host.current_theme(reactive);
            let mut ui = UiContext::new(window, theme);
            for pane in self.panes.values_mut() {
                pane.chrome.set_maximized(&mut ui, &host.language, false);
            }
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
        self.finalize_drag_immediate(window, reactive, host);
        self.finalize_lifecycle_immediate(window, reactive, host);
        if !self.panes.contains_key(pane_id) {
            return false;
        }
        self.close_active_popover_immediate(window, reactive, host);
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
                .set_maximized(&mut ui, &host.language, max_id.as_ref() == Some(id));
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
        self.finalize_drag_immediate(env.window, env.reactive, env.host);
        self.replace_pane_content_in_place(pane_id, content, env, warm_cache)
    }

    fn replace_pane_content_in_place(
        &mut self,
        pane_id: &PaneId,
        content: PaneContentSpec,
        env: &mut StageEnv<'_>,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        if !self.panes.contains_key(pane_id) {
            return false;
        }
        self.close_active_popover_immediate(env.window, env.reactive, env.host);
        if let Some(entering) = self.lifecycle.entering.remove(pane_id)
            && let EnteringPhaseState::WaitingForSpace { split_id } = entering.phase
            && self.lifecycle.split_anims.remove(&split_id).is_some()
        {
            self.restore_split_slot_styles(split_id, env.window);
            let ancestors = self.tree.ancestor_splits_of_split(split_id);
            self.sync_ancestor_split_min_sizes(&ancestors, env.window);
        }
        let target_slot = self.split_slot_for_pane(pane_id);
        let can_close = self.panes.len() > 1;
        let is_maximized_pane = self.maximized.as_ref() == Some(pane_id);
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
        if is_maximized_pane {
            let theme = env.host.current_theme(env.reactive);
            let mut ui = UiContext::new(env.window, theme);
            if let Some(pane) = self.panes.get_mut(pane_id) {
                pane.chrome.set_maximized(&mut ui, &env.host.language, true);
            }
            if self.gallery.active_pane() != Some(pane_id)
                && let Some(pane) = self.panes.get(pane_id)
            {
                let _ = env.window.reparent(pane.chrome.container, self.layout_root);
            }
        } else if self.maximized.is_none()
            && self.gallery.active_pane() != Some(pane_id)
            && let Some(slot) = target_slot
            && env.window.is_alive(slot)
            && let Some(pane) = self.panes.get(pane_id)
        {
            let _ = env.window.reparent(pane.chrome.container, slot);
            let ancestors = self.tree.ancestor_splits_of_pane(pane_id);
            self.sync_ancestor_split_min_sizes(&ancestors, env.window);
            env.window.mark_scene_dirty();
        } else {
            self.rebuild_split_dom(env.window, env.reactive, env.host);
        }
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
        self.close_active_popover(window, reactive, host);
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
            pane.chrome
                .set_follow_state(&mut ui, &host.language, true, group);
            (true, changed)
        };
        if !supports {
            return false;
        }
        if changed {
            self.document_dirty = true;
        }
        if let Some(target_group) = group {
            let accepts_follow = self
                .panes
                .get(pane_id)
                .is_some_and(PaneRuntime::accepts_follow);
            if accepts_follow
                && let Some(existing_sel) = self.follow_hub.current_selection(target_group).cloned()
            {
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
                        missing_tab_policy: self.missing_tab_policy,
                        detach_sink: Rc::clone(&self.detach_requests),
                    };
                    let _ = widget.on_follow_instrument(&existing_sel, &mut ctx);
                }
                outbox.publish_follow = None;
                self.handle_pane_outbox(pane_id, outbox, window, reactive, host);
            } else if self.follow_hub.current_selection(target_group).is_none()
                && let Some(sel) = self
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
        self.sync_dismissed_popover(window, reactive, host);
        if self
            .active_popover
            .as_ref()
            .is_some_and(|p| p.pane_id == *pane_id && p.kind == PanePopoverKind::FollowPicker)
        {
            self.close_active_popover(window, reactive, host);
            return false;
        }
        self.close_active_popover_immediate(window, reactive, host);
        let (trigger, current) = {
            let Some(pane) = self.panes.get(pane_id) else {
                return false;
            };
            if !pane.supports_follow() {
                return false;
            }
            (pane.chrome.follow_button, pane.follow_group)
        };
        let theme = host.current_theme(reactive);
        let (root, popup_id) = {
            let mut ui = UiContext::new(window, theme);
            if let Some(pane) = self.panes.get_mut(pane_id) {
                pane.chrome
                    .set_follow_menu_open(&mut ui, &host.language, true);
            }
            mount_follow_picker_popover(
                &mut ui,
                trigger,
                pane_id.clone(),
                current,
                &host.language,
                Rc::clone(&self.actions),
            )
        };
        self.active_popover = Some(ActivePanePopover {
            pane_id: pane_id.clone(),
            kind: PanePopoverKind::FollowPicker,
            root,
            popup_id,
        });
        true
    }

    pub fn open_split_menu(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        self.sync_dismissed_popover(window, reactive, host);
        if self
            .active_popover
            .as_ref()
            .is_some_and(|p| p.pane_id == *pane_id && p.kind == PanePopoverKind::SplitMenu)
        {
            self.close_active_popover(window, reactive, host);
            return false;
        }
        self.close_active_popover_immediate(window, reactive, host);
        if self.maximized.is_some() {
            return false;
        }
        let Some(trigger) = self.panes.get(pane_id).map(|p| p.chrome.split) else {
            return false;
        };
        let theme = host.current_theme(reactive);
        let (root, popup_id) = {
            let mut ui = UiContext::new(window, theme);
            if let Some(pane) = self.panes.get_mut(pane_id) {
                pane.chrome
                    .set_split_menu_open(&mut ui, &host.language, true);
            }
            mount_split_menu_popover(
                &mut ui,
                trigger,
                pane_id.clone(),
                &host.language,
                Rc::clone(&self.actions),
            )
        };
        self.active_popover = Some(ActivePanePopover {
            pane_id: pane_id.clone(),
            kind: PanePopoverKind::SplitMenu,
            root,
            popup_id,
        });
        true
    }

    pub fn close_active_popover(
        &mut self,
        window: &mut Window,
        reactive: &ReactiveRuntime,
        host: &WidgetHost,
    ) {
        if let Some(pop) = self.active_popover.take() {
            let _ = window.dismiss_overlay(pop.popup_id);
            self.reset_popover_trigger(&pop.pane_id, pop.kind, window, reactive, host);
        }
    }

    pub fn close_active_popover_immediate(
        &mut self,
        window: &mut Window,
        reactive: &ReactiveRuntime,
        host: &WidgetHost,
    ) {
        if let Some(pop) = self.active_popover.take() {
            let _ = window.close_overlay_immediately(pop.popup_id);
            self.reset_popover_trigger(&pop.pane_id, pop.kind, window, reactive, host);
        }
    }

    fn sync_dismissed_popover(
        &mut self,
        window: &mut Window,
        reactive: &ReactiveRuntime,
        host: &WidgetHost,
    ) {
        if let Some(pop) = &self.active_popover
            && (!window.has_open_popups() || !window.is_alive(pop.root))
            && let Some(pop) = self.active_popover.take()
        {
            self.reset_popover_trigger(&pop.pane_id, pop.kind, window, reactive, host);
        }
    }

    fn reset_popover_trigger(
        &mut self,
        pane_id: &PaneId,
        kind: PanePopoverKind,
        window: &mut Window,
        reactive: &ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let Some(pane) = self.panes.get_mut(pane_id) else {
            return;
        };
        let theme = host.current_theme(reactive);
        let mut ui = UiContext::new(window, theme);
        match kind {
            PanePopoverKind::FollowPicker => {
                pane.chrome
                    .set_follow_menu_open(&mut ui, &host.language, false);
            }
            PanePopoverKind::SplitMenu => {
                pane.chrome
                    .set_split_menu_open(&mut ui, &host.language, false);
            }
        }
    }

    fn handle_popover_dismissed(&mut self, popup_id: PopupId) {
        if self
            .active_popover
            .as_ref()
            .is_some_and(|p| p.popup_id == popup_id)
            && let Some(pop) = self.active_popover.take()
            && let Some(pane) = self.panes.get_mut(&pop.pane_id)
        {
            match pop.kind {
                PanePopoverKind::FollowPicker => pane.chrome.mark_follow_menu_closed_state(),
                PanePopoverKind::SplitMenu => pane.chrome.mark_split_menu_closed_state(),
            }
        }
    }

    pub fn detach_and_split(
        &mut self,
        source_pane: &PaneId,
        token: &str,
        target_pane: &PaneId,
        zone: DockZone,
        env: &mut StageEnv<'_>,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> Option<PaneId> {
        self.cancel_gallery_immediate(env.window, env.reactive, env.host);
        self.close_active_popover_immediate(env.window, env.reactive, env.host);
        if !self.panes.contains_key(target_pane) {
            return None;
        }
        let (orientation, placement) = zone
            .to_split()
            .unwrap_or((SplitOrientation::Horizontal, SplitPlacement::After));
        let mut outbox = WidgetOutbox::default();
        let detached = {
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
                missing_tab_policy: self.missing_tab_policy,
                detach_sink: Rc::clone(&self.detach_requests),
            };
            widget.detach_item(token, DetachMode::Split, &mut ctx)?
        };
        self.handle_pane_outbox(source_pane, outbox, env.window, env.reactive, env.host);

        let new_pane_id = PaneId::generate();
        if let Some(warm) = detached.pane_warm {
            warm_cache.store(
                WarmKey::pane(self.workspace_id.clone(), new_pane_id.clone()),
                warm,
            );
        }
        let new_spec = PaneSpec {
            id: new_pane_id,
            content: PaneContentSpec::Widget {
                widget_id: SmolStr::new(detached.widget_id.as_str()),
                config: detached.pane_config,
            },
            follow_group: None,
        };
        let created = self.complete_new_pane_split(
            target_pane,
            orientation,
            placement,
            new_spec,
            env,
            warm_cache,
        );
        if detached.source_now_empty {
            self.replace_pane_content_in_place(
                source_pane,
                PaneContentSpec::Empty,
                env,
                warm_cache,
            );
        }
        self.flush_follow_hub(env.window, env.reactive, env.host);
        created
    }

    pub fn detach_and_merge(
        &mut self,
        source_pane: &PaneId,
        token: &str,
        target_pane: &PaneId,
        drop_pos: LogicalPoint,
        env: &mut StageEnv<'_>,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        self.cancel_gallery_immediate(env.window, env.reactive, env.host);
        self.close_active_popover_immediate(env.window, env.reactive, env.host);
        if source_pane == target_pane
            || !self.panes.contains_key(source_pane)
            || !self.panes.contains_key(target_pane)
        {
            return false;
        }
        let Some(probe) = self
            .panes
            .get(source_pane)
            .and_then(|p| p.widget.as_ref())
            .and_then(|w| w.peek_detach(token))
        else {
            return false;
        };
        let accepted = {
            let Some(target) = self.panes.get_mut(target_pane) else {
                return false;
            };
            let Some(widget) = target.widget.as_ref() else {
                return false;
            };
            if widget.descriptor().id != probe.widget_id {
                return false;
            }
            let mut outbox = WidgetOutbox::default();
            let theme = env.host.current_theme(env.reactive);
            let ctx = WidgetContext {
                ui: UiContext::new(env.window, theme),
                reactive: env.reactive,
                host: env.host,
                scope: target.scope,
                pane_id: target.id.clone(),
                instance_id: target.instance_id,
                surface: &mut target.surface,
                outbox: &mut outbox,
                missing_tab_policy: self.missing_tab_policy,
                detach_sink: Rc::clone(&self.detach_requests),
            };
            widget.can_accept_merge(&probe, &ctx)
        };
        if !accepted {
            return false;
        }

        let mut source_outbox = WidgetOutbox::default();
        let Some(detached) = ({
            let Some(pane) = self.panes.get_mut(source_pane) else {
                return false;
            };
            let Some(widget) = pane.widget.as_mut() else {
                return false;
            };
            let theme = env.host.current_theme(env.reactive);
            let mut ctx = WidgetContext {
                ui: UiContext::new(env.window, theme),
                reactive: env.reactive,
                host: env.host,
                scope: pane.scope,
                pane_id: pane.id.clone(),
                instance_id: pane.instance_id,
                surface: &mut pane.surface,
                outbox: &mut source_outbox,
                missing_tab_policy: self.missing_tab_policy,
                detach_sink: Rc::clone(&self.detach_requests),
            };
            widget.detach_item(token, DetachMode::Merge, &mut ctx)
        }) else {
            return false;
        };
        self.handle_pane_outbox(
            source_pane,
            source_outbox,
            env.window,
            env.reactive,
            env.host,
        );

        let Some(payload) = detached.merge_payload else {
            return false;
        };
        let mut target_outbox = WidgetOutbox::default();
        let merged = {
            let Some(target) = self.panes.get_mut(target_pane) else {
                return false;
            };
            let Some(widget) = target.widget.as_mut() else {
                return false;
            };
            let theme = env.host.current_theme(env.reactive);
            let mut ctx = WidgetContext {
                ui: UiContext::new(env.window, theme),
                reactive: env.reactive,
                host: env.host,
                scope: target.scope,
                pane_id: target.id.clone(),
                instance_id: target.instance_id,
                surface: &mut target.surface,
                outbox: &mut target_outbox,
                missing_tab_policy: self.missing_tab_policy,
                detach_sink: Rc::clone(&self.detach_requests),
            };
            widget.accept_merge(payload, drop_pos, &mut ctx)
        };
        self.handle_pane_outbox(
            target_pane,
            target_outbox,
            env.window,
            env.reactive,
            env.host,
        );

        if merged && detached.source_now_empty {
            self.replace_pane_content_in_place(
                source_pane,
                PaneContentSpec::Empty,
                env,
                warm_cache,
            );
        }
        if merged {
            self.document_dirty = true;
            self.flush_follow_hub(env.window, env.reactive, env.host);
        }
        merged
    }

    pub fn begin_sash_drag(
        &mut self,
        split_id: SplitId,
        start_pos: LogicalPoint,
        modifiers: Modifiers,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        let Some(ratio) = self.tree.ratio(split_id) else {
            return false;
        };
        let Some(nodes) = self.split_containers.get(&split_id) else {
            return false;
        };
        let sash = nodes.sash;
        let head_slot = nodes.head_slot;
        let tail_slot = nodes.tail_slot;
        let container_rect = window
            .node_geometry(nodes.container)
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
        let (head_min, tail_min) = match orientation {
            SplitOrientation::Horizontal => (head_min_sz.width.value(), tail_min_sz.width.value()),
            SplitOrientation::Vertical => (head_min_sz.height.value(), tail_min_sz.height.value()),
        };
        let snap_enabled = modifiers.contains(Modifiers::SHIFT);
        let session = SashDragSession::new(
            split_id,
            orientation,
            ratio,
            start_pos,
            container_rect.size,
            (head_min, tail_min),
            snap_enabled,
        );
        let initial_ratio = session.snapped_stop.map_or(ratio, SashSnapStop::ratio);
        let outcome = SashDragOutcome {
            ratio: initial_ratio,
            snapped_stop: session.snapped_stop,
            snap_enabled,
        };
        let side_sizes = session.side_sizes(outcome.ratio);
        self.drag.begin_sash(session);
        self.apply_split_ratio(split_id, outcome.ratio, window);
        {
            let theme = host.current_theme(reactive);
            let mut ui = UiContext::new(window, theme);
            self.sash_resize_overlay.activate(
                &mut ui,
                &host.language,
                split_id,
                (head_slot, tail_slot),
                outcome,
                side_sizes,
            );
        }
        window.capture_pointer(sash);
        true
    }

    pub fn update_sash_drag(
        &mut self,
        current_pos: LogicalPoint,
        modifiers: Modifiers,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        let Some(session) = self.drag.sash_drag.as_mut() else {
            return false;
        };
        let split_id = session.split_id;
        let snap_enabled = modifiers.contains(Modifiers::SHIFT);
        let outcome = session.solve(current_pos, snap_enabled);
        let side_sizes = session.side_sizes(outcome.ratio);
        let applied = self.apply_split_ratio(split_id, outcome.ratio, window);
        let theme = host.current_theme(reactive);
        let mut ui = UiContext::new(window, theme);
        self.sash_resize_overlay
            .update(&mut ui, &host.language, outcome, side_sizes);
        applied
    }

    pub fn update_sash_drag_modifiers(
        &mut self,
        snap_enabled: bool,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        let Some(session) = self.drag.sash_drag.as_mut() else {
            return false;
        };
        if session.snap_enabled == snap_enabled {
            return true;
        }
        let split_id = session.split_id;
        let outcome = session.resolve_for_modifiers(snap_enabled);
        let side_sizes = session.side_sizes(outcome.ratio);
        let applied = self.apply_split_ratio(split_id, outcome.ratio, window);
        let theme = host.current_theme(reactive);
        let mut ui = UiContext::new(window, theme);
        self.sash_resize_overlay
            .update(&mut ui, &host.language, outcome, side_sizes);
        applied
    }

    pub fn cancel_sash_drag(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        let Some(session) = self.drag.sash_drag.take() else {
            return false;
        };
        if let Some(nodes) = self.split_containers.get(&session.split_id) {
            window.release_pointer(nodes.sash);
        }
        let outcome = SashDragOutcome {
            ratio: session.original_ratio,
            snapped_stop: None,
            snap_enabled: session.snap_enabled,
        };
        let side_sizes = session.side_sizes(session.original_ratio);
        let applied = self.apply_split_ratio(session.split_id, session.original_ratio, window);
        {
            let theme = host.current_theme(reactive);
            let mut ui = UiContext::new(window, theme);
            self.sash_resize_overlay
                .update(&mut ui, &host.language, outcome, side_sizes);
        }
        self.sash_resize_overlay
            .begin_fade_out(window, self.hidden_park);
        applied
    }

    pub fn finish_sash_drag(&mut self, window: &mut Window) -> bool {
        let Some(split_id) = self.drag.finish_sash() else {
            return false;
        };
        if let Some(nodes) = self.split_containers.get(&split_id) {
            window.release_pointer(nodes.sash);
        }
        self.sash_resize_overlay
            .begin_fade_out(window, self.hidden_park);
        self.document_dirty = true;
        true
    }

    pub fn begin_pane_drag(
        &mut self,
        origin: DragOrigin,
        start_pos: LogicalPoint,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        if self.drag_state.phase.is_visual_active() {
            self.finalize_drag_immediate(window, reactive, host);
        }
        if self.gallery.phase().is_active() {
            return;
        }
        if matches!(origin, DragOrigin::Pane(_))
            && (self.panes.len() <= 1 || self.maximized.is_some())
        {
            return;
        }
        if let DragOrigin::Pane(ref source_id) = origin
            && !self.panes.contains_key(source_id)
        {
            return;
        }
        self.close_active_popover_immediate(window, reactive, host);
        self.drag.begin_pane_or_tab(origin, start_pos);
        self.drag_state.phase = PaneDragPhase::Pending;
        window.capture_pointer_with_cursor(self.floating_drag.capture_node(), Cursor::Grabbing);
    }

    pub fn update_pane_drag(
        &mut self,
        current_pos: LogicalPoint,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let Some(just_activated) = self.drag.check_activation(current_pos) else {
            return;
        };
        let Some((origin, start_pos)) = self
            .drag
            .pane_drag
            .as_ref()
            .map(|s| (s.origin.clone(), s.start_pos))
        else {
            return;
        };
        if just_activated {
            let ok = match &origin {
                DragOrigin::Pane(source_id) => self.activate_pane_drag(
                    source_id,
                    start_pos,
                    current_pos,
                    window,
                    reactive,
                    host,
                ),
                DragOrigin::Detach {
                    source_pane,
                    token,
                    preview,
                    ..
                } => self.activate_detach_drag(
                    source_pane,
                    token,
                    preview,
                    (start_pos, current_pos),
                    window,
                    reactive,
                    host,
                ),
            };
            if !ok {
                window.release_pointer(self.floating_drag.capture_node());
                let _ = self.drag.cancel_pane_drag();
                self.drag_state.phase = PaneDragPhase::Idle;
                return;
            }
        } else {
            let dx = current_pos.x.value() - start_pos.x.value();
            let dy = current_pos.y.value() - start_pos.y.value();
            self.floating_drag.update_translate(window, dx, dy);
        }

        let target = match &origin {
            DragOrigin::Pane(_) => {
                self.sync_cached_pane_rects(window);
                self.drag
                    .evaluate_drop_target(current_pos, &self.drag_state.cached_pane_rects)
                    .cloned()
            }
            DragOrigin::Detach { .. } => self
                .drag
                .evaluate_detach_drop_target(current_pos, &self.drag_state.cached_drop_panes)
                .cloned(),
        };
        self.drop_overlay.set_target(window, target.as_ref());
    }

    pub fn cancel_active_drag(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        if self.drag.sash_drag.is_some() {
            return self.cancel_sash_drag(window, reactive, host);
        }
        if self.drag.pane_drag.is_some() {
            return self.cancel_pane_drag(window, reactive, host);
        }
        false
    }

    pub fn cancel_pane_drag(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        window.release_pointer(self.floating_drag.capture_node());
        let Some(session) = self.drag.cancel_pane_drag() else {
            return false;
        };
        if !session.active {
            self.drag_state.phase = PaneDragPhase::Idle;
            return true;
        }
        self.begin_cancel_settle(session.origin, window, reactive, host);
        true
    }

    pub fn finish_pane_drag(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        window.release_pointer(self.floating_drag.capture_node());
        let Some(session) = self.drag.finish_pane_drag() else {
            return false;
        };
        if !session.active {
            self.drag_state.phase = PaneDragPhase::Idle;
            return false;
        }
        self.drop_overlay.set_target(window, None);
        let Some(target) = session.drop_target else {
            self.begin_cancel_settle(session.origin, window, reactive, host);
            return false;
        };
        let drop_pos = session.last_pos;
        match session.origin {
            DragOrigin::Pane(source_pane) => {
                self.finish_pane_drop(source_pane, target, window, reactive, host)
            }
            DragOrigin::Detach {
                source_pane,
                token,
                allow_split,
                ..
            } => {
                let mut env = StageEnv::new(window, reactive, registry, host);
                self.finish_detach_drop(
                    &source_pane,
                    &token,
                    allow_split,
                    target,
                    drop_pos,
                    &mut env,
                    warm_cache,
                )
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
        let Some(geom) = window.node_geometry(pane.chrome.container) else {
            return;
        };
        let preview = crate::pane::drag::zone_preview_rect(geom.world_rect, zone);
        let theme = host.current_theme(reactive);
        let mut ui = UiContext::new(window, theme);
        self.drop_overlay.show_immediate(&mut ui, preview);
    }

    fn activate_pane_drag(
        &mut self,
        source_id: &PaneId,
        start_pos: LogicalPoint,
        current_pos: LogicalPoint,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        self.finalize_lifecycle_immediate(window, reactive, host);
        let Some(parent_info) = self.tree.parent_split_of(source_id) else {
            return false;
        };
        let Some(split_nodes) = self.split_containers.get(&parent_info.split_id) else {
            return false;
        };
        let source_slot = match parent_info.side {
            SplitSide::Head => split_nodes.head_slot,
            SplitSide::Tail => split_nodes.tail_slot,
        };
        let Some(pane_container) = self.panes.get(source_id).map(|p| p.chrome.container) else {
            return false;
        };
        let Some(source_world) = window.node_geometry(pane_container).map(|g| g.world_rect) else {
            return false;
        };
        let stage_origin = window
            .node_geometry(self.stage_root)
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let source_local = LogicalRect::new(
            px(source_world.origin.x.value() - stage_origin.x.value()),
            px(source_world.origin.y.value() - stage_origin.y.value()),
            source_world.size.width,
            source_world.size.height,
        );
        let init_translate = LogicalPoint::new(
            px(current_pos.x.value() - start_pos.x.value()),
            px(current_pos.y.value() - start_pos.y.value()),
        );
        let full_side_grow = match parent_info.side {
            SplitSide::Head => parent_info.ratio.get(),
            SplitSide::Tail => 1.0 - parent_info.ratio.get(),
        };

        let _ = window.reparent(pane_container, self.floating_drag.pane_host());
        let theme = host.current_theme(reactive);
        {
            let mut ui = UiContext::new(window, theme);
            if let Some(pane) = self.panes.get(source_id) {
                pane.chrome.set_floating_drag_surface(&mut ui, true);
            }
            self.floating_drag
                .activate_pane(&mut ui, source_local, init_translate);
            self.drop_overlay.prepare_for_drag(&mut ui);
        }

        let reduce = window.reduce_motion();
        let mut anim = SplitFlexAnim::new(
            SplitFlexSpec {
                split_id: parent_info.split_id,
                collapsed_side: parent_info.side,
                orientation: parent_info.orientation,
                full_side_grow,
            },
            0.0,
            1.0,
            window.clock_s(),
            reduce,
        );
        let init_t = anim.sample(window.clock_s(), reduce);
        self.apply_split_flex_frame(anim.spec, init_t, window);

        self.drag_state.phase = PaneDragPhase::DraggingPane;
        self.drag_state.hoisted_pane = Some(source_id.clone());
        self.drag_state.hoisted_target_slot = Some(source_slot);
        self.drag_state.original_tree = Some(self.tree.clone());
        self.drag_state.original_parent = Some(parent_info);
        self.drag_state.split_anim = (!anim.is_finished()).then_some(anim);
        self.drag_state.flight_anim = None;
        self.drag_state.pane_rects_dirty = true;
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn activate_detach_drag(
        &mut self,
        source_pane: &PaneId,
        token: &str,
        preview: &DetachPreview,
        (start_pos, current_pos): (LogicalPoint, LogicalPoint),
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        self.finalize_lifecycle_immediate(window, reactive, host);
        let Some(probe) = self
            .panes
            .get(source_pane)
            .and_then(|p| p.widget.as_ref())
            .and_then(|w| w.peek_detach(token))
        else {
            return false;
        };

        self.drag_state.cached_drop_panes.clear();
        let pane_ids: Vec<PaneId> = self.panes.keys().cloned().collect();
        for pid in pane_ids {
            let Some((pane_rect, header_rect)) = self.panes.get(&pid).and_then(|p| {
                let pr = window.node_geometry(p.chrome.container)?.world_rect;
                if pr.size.width.value() <= 1.0 || pr.size.height.value() <= 1.0 {
                    return None;
                }
                let hr = window
                    .node_geometry(p.chrome.header_row)
                    .map_or(LogicalRect::ZERO, |g| g.world_rect);
                Some((pr, hr))
            }) else {
                continue;
            };
            let can_merge = if &pid == source_pane {
                false
            } else if let Some(pane) = self.panes.get_mut(&pid)
                && let Some(widget) = pane.widget.as_ref()
                && widget.descriptor().id == probe.widget_id
            {
                let mut outbox = WidgetOutbox::default();
                let theme = host.current_theme(reactive);
                let ctx = WidgetContext {
                    ui: UiContext::new(window, theme),
                    reactive,
                    host,
                    scope: pane.scope,
                    pane_id: pane.id.clone(),
                    instance_id: pane.instance_id,
                    surface: &mut pane.surface,
                    outbox: &mut outbox,
                    missing_tab_policy: self.missing_tab_policy,
                    detach_sink: Rc::clone(&self.detach_requests),
                };
                widget.can_accept_merge(&probe, &ctx)
            } else {
                false
            };
            self.drag_state.cached_drop_panes.push(CachedDropPane {
                pane_id: pid,
                pane_rect,
                header_rect,
                can_merge,
            });
        }

        let stage_origin = window
            .node_geometry(self.stage_root)
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let local_origin = LogicalPoint::new(
            px(start_pos.x.value() - stage_origin.x.value() - 36.0),
            px(start_pos.y.value() - stage_origin.y.value() - 13.0),
        );
        let init_translate = LogicalPoint::new(
            px(current_pos.x.value() - start_pos.x.value()),
            px(current_pos.y.value() - start_pos.y.value()),
        );
        let theme = host.current_theme(reactive);
        {
            let mut ui = UiContext::new(window, theme);
            self.floating_drag
                .activate_detach(&mut ui, preview, local_origin, init_translate);
            self.drop_overlay.prepare_for_drag(&mut ui);
        }
        window.capture_pointer_with_cursor(self.floating_drag.capture_node(), Cursor::Grabbing);
        self.drag_state.phase = PaneDragPhase::DraggingTab;
        self.drag_state.hoisted_pane = None;
        self.drag_state.hoisted_target_slot = None;
        self.drag_state.original_tree = None;
        self.drag_state.original_parent = None;
        self.drag_state.split_anim = None;
        self.drag_state.flight_anim = None;
        self.drag_state.pane_rects_dirty = false;
        true
    }

    fn begin_detach_drag(
        &mut self,
        pane_id: PaneId,
        req: DetachDragRequest,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        if self.drag_state.phase.is_visual_active() {
            self.finalize_drag_immediate(window, reactive, host);
        }
        if self.gallery.phase().is_active() || !self.panes.contains_key(&pane_id) {
            return;
        }
        self.close_active_popover_immediate(window, reactive, host);
        let origin = DragOrigin::Detach {
            source_pane: pane_id.clone(),
            token: req.token.clone(),
            preview: req.preview.clone(),
            allow_split: req.allow_split,
        };
        self.drag.begin_pane_or_tab(origin, req.start_pos);
        if let Some(session) = self.drag.pane_drag.as_mut() {
            session.active = true;
            session.last_pos = req.current_pos;
        }
        if !self.activate_detach_drag(
            &pane_id,
            &req.token,
            &req.preview,
            (req.start_pos, req.current_pos),
            window,
            reactive,
            host,
        ) {
            window.release_pointer(self.floating_drag.capture_node());
            let _ = self.drag.cancel_pane_drag();
            self.drag_state.phase = PaneDragPhase::Idle;
            return;
        }
        let target = self
            .drag
            .evaluate_detach_drop_target(req.current_pos, &self.drag_state.cached_drop_panes)
            .cloned();
        self.drop_overlay.set_target(window, target.as_ref());
    }

    fn begin_cancel_settle(
        &mut self,
        origin: DragOrigin,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        self.drop_overlay.set_target(window, None);
        if window.reduce_motion() {
            self.finalize_drag_immediate(window, reactive, host);
            return;
        }
        match origin {
            DragOrigin::Pane(_) => {
                let now_s = window.clock_s();
                let mut anim = if let Some(mut existing) = self.drag_state.split_anim.take() {
                    existing.retarget(0.0, now_s, false);
                    existing
                } else if let Some(parent_info) = &self.drag_state.original_parent {
                    let full_side_grow = match parent_info.side {
                        SplitSide::Head => parent_info.ratio.get(),
                        SplitSide::Tail => 1.0 - parent_info.ratio.get(),
                    };
                    SplitFlexAnim::new(
                        SplitFlexSpec {
                            split_id: parent_info.split_id,
                            collapsed_side: parent_info.side,
                            orientation: parent_info.orientation,
                            full_side_grow,
                        },
                        1.0,
                        0.0,
                        now_s,
                        false,
                    )
                } else {
                    self.finalize_drag_immediate(window, reactive, host);
                    return;
                };
                let t = anim.sample(now_s, false);
                self.apply_split_flex_frame(anim.spec, t, window);
                self.floating_drag.start_pane_gpu_flight(window, 0.0, 0.0);
                self.drag_state.split_anim = (!anim.is_finished()).then_some(anim);
                self.drag_state.flight_anim = Some(PaneFlightAnim::GpuTranslate);
                self.drag_state.phase = PaneDragPhase::SettlingCancel;
            }
            DragOrigin::Detach { .. } => {
                self.floating_drag.start_tab_fade_out(window);
                self.drag_state.phase = PaneDragPhase::SettlingTabCancel;
            }
        }
    }

    fn finish_pane_drop(
        &mut self,
        source_pane: PaneId,
        target: crate::pane::drag::DropTarget,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) -> bool {
        let stage_origin = window
            .node_geometry(self.stage_root)
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let layout_rect = window.node_geometry(self.layout_root).map_or_else(
            || {
                LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    window.viewport().width,
                    window.viewport().height,
                )
            },
            |g| g.world_rect,
        );
        let cur_local = self
            .floating_drag
            .current_local_rect(window)
            .unwrap_or(self.floating_drag.base_local_rect());
        let prev_t = self.drag_state.split_anim.map_or(1.0, |a| a.current_t());
        let original_parent = self.drag_state.original_parent.clone();

        if target.zone == DockZone::CenterSwap {
            if let Some(orig) = self.drag_state.original_tree.take() {
                self.tree = orig;
            }
            if !self.tree.swap_panes(&source_pane, &target.target_pane) {
                self.begin_cancel_settle(DragOrigin::Pane(source_pane), window, reactive, host);
                return false;
            }
            if self.maximized.is_some() {
                self.maximized = None;
            }
            self.document_dirty = true;
            if window.reduce_motion() {
                self.drag_state.hoisted_pane = None;
                self.drag_state.hoisted_target_slot = None;
                self.drag_state.original_parent = None;
                self.drag_state.split_anim = None;
                self.drag_state.flight_anim = None;
                self.drag_state.phase = PaneDragPhase::Idle;
                let theme = host.current_theme(reactive);
                {
                    let mut ui = UiContext::new(window, theme);
                    if let Some(p) = self.panes.get(&source_pane) {
                        p.chrome.set_floating_drag_surface(&mut ui, false);
                    }
                }
                self.floating_drag.deactivate_immediate(window);
                self.drop_overlay.deactivate_immediate(window);
                self.rebuild_split_dom(window, reactive, host);
                return true;
            }

            let final_rects = self.tree.compute_pane_rects(layout_rect, SASH_THICKNESS_PX);
            let target_world = final_rects
                .get(&source_pane)
                .copied()
                .unwrap_or(target.preview_rect);
            let target_local = LogicalRect::new(
                px(target_world.origin.x.value() - stage_origin.x.value()),
                px(target_world.origin.y.value() - stage_origin.y.value()),
                target_world.size.width,
                target_world.size.height,
            );
            self.drag_state.hoisted_pane = Some(source_pane);
            self.rebuild_split_dom(window, reactive, host);

            let now_s = window.clock_s();
            let split_anim = original_parent.and_then(|parent_info| {
                self.split_containers
                    .contains_key(&parent_info.split_id)
                    .then(|| {
                        let (anim_side, full_side_grow) = if parent_info.sibling_leaf.as_ref()
                            == Some(&target.target_pane)
                        {
                            match parent_info.side {
                                SplitSide::Head => (SplitSide::Tail, 1.0 - parent_info.ratio.get()),
                                SplitSide::Tail => (SplitSide::Head, parent_info.ratio.get()),
                            }
                        } else {
                            let grow = match parent_info.side {
                                SplitSide::Head => parent_info.ratio.get(),
                                SplitSide::Tail => 1.0 - parent_info.ratio.get(),
                            };
                            (parent_info.side, grow)
                        };
                        let mut anim = SplitFlexAnim::new(
                            SplitFlexSpec {
                                split_id: parent_info.split_id,
                                collapsed_side: anim_side,
                                orientation: parent_info.orientation,
                                full_side_grow,
                            },
                            prev_t,
                            0.0,
                            now_s,
                            false,
                        );
                        let init_t = anim.sample(now_s, false);
                        self.apply_split_flex_frame(anim.spec, init_t, window);
                        anim
                    })
            });
            self.drag_state.split_anim = split_anim.filter(|a| !a.is_finished());
            self.start_pane_landing_flight(cur_local, target_local, window, reactive, host);
            self.drag_state.phase = PaneDragPhase::SettlingSwap;
            return true;
        }

        if let Some(orig) = self.drag_state.original_tree.take() {
            self.tree = orig;
        }
        let Some(Some(new_split_id)) =
            self.tree
                .dock_pane_returning_split(&source_pane, &target.target_pane, target.zone)
        else {
            self.begin_cancel_settle(DragOrigin::Pane(source_pane), window, reactive, host);
            return false;
        };
        if self.maximized.is_some() {
            self.maximized = None;
        }
        self.document_dirty = true;
        if window.reduce_motion() {
            self.drag_state.hoisted_pane = None;
            self.drag_state.hoisted_target_slot = None;
            self.drag_state.original_parent = None;
            self.drag_state.split_anim = None;
            self.drag_state.flight_anim = None;
            self.drag_state.phase = PaneDragPhase::Idle;
            let theme = host.current_theme(reactive);
            {
                let mut ui = UiContext::new(window, theme);
                if let Some(p) = self.panes.get(&source_pane) {
                    p.chrome.set_floating_drag_surface(&mut ui, false);
                }
            }
            self.floating_drag.deactivate_immediate(window);
            self.drop_overlay.deactivate_immediate(window);
            self.rebuild_split_dom(window, reactive, host);
            return true;
        }

        let final_rects = self.tree.compute_pane_rects(layout_rect, SASH_THICKNESS_PX);
        let target_world = final_rects
            .get(&source_pane)
            .copied()
            .unwrap_or(target.preview_rect);
        let target_local = LogicalRect::new(
            px(target_world.origin.x.value() - stage_origin.x.value()),
            px(target_world.origin.y.value() - stage_origin.y.value()),
            target_world.size.width,
            target_world.size.height,
        );
        let new_parent = self.tree.parent_split_of(&source_pane);
        self.drag_state.hoisted_pane = Some(source_pane);
        self.rebuild_split_dom(window, reactive, host);

        let now_s = window.clock_s();
        let split_anim = new_parent.filter(|p| p.split_id == new_split_id).map(|p| {
            let mut anim = SplitFlexAnim::new(
                SplitFlexSpec {
                    split_id: p.split_id,
                    collapsed_side: p.side,
                    orientation: p.orientation,
                    full_side_grow: 0.5,
                },
                1.0,
                0.0,
                now_s,
                false,
            );
            let init_t = anim.sample(now_s, false);
            self.apply_split_flex_frame(anim.spec, init_t, window);
            anim
        });
        self.drag_state.split_anim = split_anim.filter(|a| !a.is_finished());
        self.start_pane_landing_flight(cur_local, target_local, window, reactive, host);
        self.drag_state.phase = PaneDragPhase::SettlingSplit;
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_detach_drop(
        &mut self,
        source_pane: &PaneId,
        token: &str,
        allow_split: bool,
        target: crate::pane::drag::DropTarget,
        drop_pos: LogicalPoint,
        env: &mut StageEnv<'_>,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> bool {
        if target.zone == DockZone::MergeTab {
            if !self.detach_and_merge(
                source_pane,
                token,
                &target.target_pane,
                drop_pos,
                env,
                warm_cache,
            ) {
                self.floating_drag.start_tab_fade_out(env.window);
                self.drag_state.phase = PaneDragPhase::SettlingTabCancel;
                return false;
            }
            if env.window.reduce_motion() {
                self.floating_drag.deactivate_immediate(env.window);
                self.drop_overlay.deactivate_immediate(env.window);
                self.drag_state.phase = PaneDragPhase::Idle;
                self.drag_state.cached_drop_panes.clear();
                return true;
            }
            self.floating_drag.start_tab_fade_out(env.window);
            self.drag_state.phase = PaneDragPhase::SettlingTabMerge;
            return true;
        }
        if !allow_split {
            self.floating_drag.start_tab_fade_out(env.window);
            self.drag_state.phase = PaneDragPhase::SettlingTabCancel;
            return false;
        }
        let Some(_new_pane_id) = self.detach_and_split(
            source_pane,
            token,
            &target.target_pane,
            target.zone,
            env,
            warm_cache,
        ) else {
            self.floating_drag.start_tab_fade_out(env.window);
            self.drag_state.phase = PaneDragPhase::SettlingTabCancel;
            return false;
        };
        if env.window.reduce_motion() {
            self.floating_drag.deactivate_immediate(env.window);
            self.drop_overlay.deactivate_immediate(env.window);
            self.drag_state.phase = PaneDragPhase::Idle;
            self.drag_state.cached_drop_panes.clear();
            return true;
        }
        self.floating_drag.start_tab_fade_out(env.window);
        self.drag_state.phase = PaneDragPhase::SettlingTabSplit;
        true
    }

    fn start_pane_landing_flight(
        &mut self,
        cur_local: LogicalRect,
        target_local: LogicalRect,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let same_size = (cur_local.size.width.value() - target_local.size.width.value()).abs()
            <= 1.0
            && (cur_local.size.height.value() - target_local.size.height.value()).abs() <= 1.0;
        if same_size {
            let base = self.floating_drag.base_local_rect().origin;
            let target_dx = target_local.origin.x.value() - base.x.value();
            let target_dy = target_local.origin.y.value() - base.y.value();
            self.floating_drag
                .start_pane_gpu_flight(window, target_dx, target_dy);
            self.drag_state.flight_anim = Some(PaneFlightAnim::GpuTranslate);
        } else {
            let panel_radius = host.current_theme(reactive).radius.base;
            self.floating_drag.update_translate(window, 0.0, 0.0);
            self.floating_drag
                .set_pane_local_rect(window, cur_local, panel_radius);
            self.floating_drag.start_pane_opacity_to_solid(window);
            let anim = PaneFlightAnim::start_morph(
                cur_local,
                target_local,
                window.clock_s(),
                window.reduce_motion(),
            );
            self.drag_state.flight_anim = Some(anim);
        }
    }

    fn tick_drag_animations(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        self.sash_resize_overlay.tick(window, self.hidden_park);
        if !self.drag_state.phase.is_visual_active() {
            return;
        }
        let now_s = window.clock_s();
        let reduce = window.reduce_motion();

        if let Some(mut anim) = self.drag_state.split_anim {
            let dpr = window.scale().value().max(1.0);
            let extent_phys = self
                .split_containers
                .get(&anim.spec.split_id)
                .map_or(0.0, |n| {
                    self.measure_slot_extent(n.container, anim.spec.orientation, window) * dpr
                });
            let (t, needs_apply) = anim.sample_with_extent(now_s, reduce, extent_phys);
            let finished = anim.is_finished();
            if needs_apply || finished {
                self.apply_split_flex_frame(anim.spec, t, window);
                self.drag_state.pane_rects_dirty = true;
            }
            if finished {
                if t <= 0.001 {
                    self.restore_split_slot_styles(anim.spec.split_id, window);
                }
                self.drag_state.split_anim = None;
            } else {
                self.drag_state.split_anim = Some(anim);
            }
            if self.drag_state.phase == PaneDragPhase::DraggingPane
                && let Some(last_pos) = self.drag.pane_drag.as_ref().map(|s| s.last_pos)
            {
                self.sync_cached_pane_rects(window);
                let target = self
                    .drag
                    .evaluate_drop_target(last_pos, &self.drag_state.cached_pane_rects)
                    .cloned();
                self.drop_overlay.set_target(window, target.as_ref());
            }
        }

        if let Some(ref mut flight) = self.drag_state.flight_anim
            && let Some((rect, _)) = flight.sample_morph(now_s, reduce)
        {
            let panel_radius = host.current_theme(reactive).radius.base;
            self.floating_drag
                .set_pane_local_rect(window, rect, panel_radius);
        }

        match self.drag_state.phase {
            PaneDragPhase::SettlingCancel
            | PaneDragPhase::SettlingSplit
            | PaneDragPhase::SettlingSwap => {
                let split_done = self.drag_state.split_anim.is_none();
                let flight_done = self
                    .drag_state
                    .flight_anim
                    .as_ref()
                    .is_none_or(PaneFlightAnim::is_morph_finished);
                let host_done = !self.floating_drag.is_host_animating(window);
                if split_done && flight_done && host_done {
                    self.complete_pane_settle(window, reactive, host);
                }
            }
            PaneDragPhase::SettlingTabCancel
            | PaneDragPhase::SettlingTabSplit
            | PaneDragPhase::SettlingTabMerge => {
                let split_done = self.drag_state.split_anim.is_none();
                let host_done = !self.floating_drag.is_host_animating(window);
                let preview_done = !self.drop_overlay.is_animating(window);
                if split_done && host_done && preview_done {
                    self.floating_drag.deactivate_immediate(window);
                    self.drop_overlay.deactivate_immediate(window);
                    self.drag_state.phase = PaneDragPhase::Idle;
                    self.drag_state.pane_rects_dirty = true;
                    self.drag_state.cached_drop_panes.clear();
                }
            }
            _ => {}
        }
    }

    fn complete_pane_settle(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let hoisted_pane = self.drag_state.hoisted_pane.take();
        let target_slot = self.drag_state.hoisted_target_slot.take();
        self.drag_state.original_tree = None;
        self.drag_state.original_parent = None;
        self.drag_state.split_anim = None;
        self.drag_state.flight_anim = None;
        self.drag_state.phase = PaneDragPhase::Idle;
        self.drag_state.pane_rects_dirty = true;

        let mut reparented = false;
        if let Some(pid) = &hoisted_pane {
            let theme = host.current_theme(reactive);
            {
                let mut ui = UiContext::new(window, theme);
                if let Some(pane) = self.panes.get(pid) {
                    pane.chrome.set_floating_drag_surface(&mut ui, false);
                }
            }
            if let (Some(slot), Some(pane)) = (target_slot, self.panes.get(pid))
                && window.is_alive(slot)
            {
                reparented = window.reparent(pane.chrome.container, slot).is_ok();
            }
        }
        self.floating_drag.deactivate_immediate(window);
        self.drop_overlay.deactivate_immediate(window);
        if hoisted_pane.is_some() && !reparented {
            self.rebuild_split_dom(window, reactive, host);
        }
    }

    fn finalize_drag_immediate(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        if let Some((split_id, original)) = self.drag.cancel_sash() {
            if let Some(nodes) = self.split_containers.get(&split_id) {
                window.release_pointer(nodes.sash);
            }
            self.apply_split_ratio(split_id, original, window);
        }
        self.sash_resize_overlay
            .deactivate_immediate(window, self.hidden_park);
        window.release_pointer(self.floating_drag.capture_node());
        let _ = self.drag.cancel_pane_drag();
        let was_phase = self.drag_state.phase;
        if was_phase == PaneDragPhase::DraggingPane
            && let Some(orig) = self.drag_state.original_tree.take()
        {
            self.tree = orig;
        }
        if let Some(pid) = self.drag_state.hoisted_pane.take() {
            let theme = host.current_theme(reactive);
            let mut ui = UiContext::new(window, theme);
            if let Some(pane) = self.panes.get(&pid) {
                pane.chrome.set_floating_drag_surface(&mut ui, false);
            }
        }
        self.drag_state.hoisted_target_slot = None;
        self.drag_state.original_tree = None;
        self.drag_state.original_parent = None;
        self.drag_state.split_anim = None;
        self.drag_state.flight_anim = None;
        self.drag_state.phase = PaneDragPhase::Idle;
        self.drag_state.pane_rects_dirty = true;
        self.drag_state.cached_drop_panes.clear();
        self.floating_drag.deactivate_immediate(window);
        self.drop_overlay.deactivate_immediate(window);
        if matches!(
            was_phase,
            PaneDragPhase::DraggingPane
                | PaneDragPhase::SettlingCancel
                | PaneDragPhase::SettlingSplit
                | PaneDragPhase::SettlingSwap
                | PaneDragPhase::SettlingTabSplit
                | PaneDragPhase::SettlingTabMerge
        ) {
            self.rebuild_split_dom(window, reactive, host);
        }
    }

    fn sync_cached_pane_rects(&mut self, window: &Window) {
        let cur_layout = window
            .node_geometry(self.layout_root)
            .map_or(LogicalRect::ZERO, |g| g.world_rect);
        if !self.drag_state.pane_rects_dirty && cur_layout == self.drag_state.last_layout_rect {
            return;
        }
        self.drag_state.last_layout_rect = cur_layout;
        self.drag_state.pane_rects_dirty = false;
        self.drag_state.cached_pane_rects.clear();
        for (id, pane) in &self.panes {
            if self.drag_state.hoisted_pane.as_ref() == Some(id) {
                continue;
            }
            if let Some(geom) = window.node_geometry(pane.chrome.container)
                && geom.world_rect.size.width.value() > 1.0
                && geom.world_rect.size.height.value() > 1.0
            {
                self.drag_state
                    .cached_pane_rects
                    .push((id.clone(), geom.world_rect));
            }
        }
    }

    fn apply_split_flex_frame(&self, spec: SplitFlexSpec, t: f32, window: &mut Window) {
        let Some(nodes) = self.split_containers.get(&spec.split_id) else {
            return;
        };
        let t = t.clamp(0.0, 1.0);
        let side_grow = (spec.full_side_grow * (1.0 - t)).max(0.0);
        let other_grow = (1.0 - side_grow).max(0.0);
        let sash_px = (SASH_THICKNESS_PX * (1.0 - t)).max(0.0);
        let collapsed = t >= 0.999;

        let (collapsed_slot, other_slot) = match spec.collapsed_side {
            SplitSide::Head => (nodes.head_slot, nodes.tail_slot),
            SplitSide::Tail => (nodes.tail_slot, nodes.head_slot),
        };

        let collapsed_layout = if collapsed {
            LayoutStyle::default().display_none()
        } else {
            match spec.orientation {
                SplitOrientation::Horizontal => LayoutStyle::default()
                    .column()
                    .height_percent(1.0)
                    .flex_grow(side_grow)
                    .flex_basis(px(0.0))
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
                SplitOrientation::Vertical => LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(side_grow)
                    .flex_basis(px(0.0))
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
            }
        };
        let other_layout = match spec.orientation {
            SplitOrientation::Horizontal => LayoutStyle::default()
                .column()
                .height_percent(1.0)
                .flex_grow(other_grow)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0)),
            SplitOrientation::Vertical => LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(other_grow)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0)),
        };
        let sash_layout = if collapsed || sash_px <= 0.1 {
            LayoutStyle::default().display_none()
        } else {
            match spec.orientation {
                SplitOrientation::Horizontal => LayoutStyle::default()
                    .width(px(sash_px))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
                SplitOrientation::Vertical => LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(sash_px))
                    .flex_shrink(0.0),
            }
        };

        let _ = window.set_layout_style(collapsed_slot, collapsed_layout);
        let _ = window.set_layout_style(other_slot, other_layout);
        let _ = window.set_layout_style(nodes.sash, sash_layout);
    }

    fn pane_min_size_or_zero(&self, pid: &PaneId) -> LogicalSize {
        if let Some(p) = self.panes.get(pid) {
            return p.min_size();
        }
        if let Some(c) = self.lifecycle.closing.get(pid) {
            return c
                .runtime
                .as_ref()
                .map_or(LogicalSize::ZERO, PaneRuntime::min_size);
        }
        LogicalSize::new(px(DEFAULT_PANE_MIN_WIDTH), px(DEFAULT_PANE_MIN_HEIGHT))
    }

    fn restore_split_slot_styles(&self, split_id: SplitId, window: &mut Window) {
        let Some(nodes) = self.split_containers.get(&split_id) else {
            return;
        };
        let Some(ratio) = self.tree.ratio(split_id) else {
            return;
        };
        let Some((orientation, head_min, tail_min)) = self.tree.split_children_min_sizes(
            split_id,
            &|pid| self.pane_min_size_or_zero(pid),
            SASH_THICKNESS_PX,
        ) else {
            return;
        };
        let r = ratio.get();
        let (head_layout, sash_layout, tail_layout) = match orientation {
            SplitOrientation::Horizontal => (
                LayoutStyle::default()
                    .column()
                    .relative()
                    .height_percent(1.0)
                    .flex_grow(r)
                    .flex_basis(px(0.0))
                    .min_size(head_min.width, head_min.height),
                LayoutStyle::default()
                    .width(px(SASH_THICKNESS_PX))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
                LayoutStyle::default()
                    .column()
                    .relative()
                    .height_percent(1.0)
                    .flex_grow(1.0 - r)
                    .flex_basis(px(0.0))
                    .min_size(tail_min.width, tail_min.height),
            ),
            SplitOrientation::Vertical => (
                LayoutStyle::default()
                    .column()
                    .relative()
                    .width_percent(1.0)
                    .flex_grow(r)
                    .flex_basis(px(0.0))
                    .min_size(head_min.width, head_min.height),
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(SASH_THICKNESS_PX))
                    .flex_shrink(0.0),
                LayoutStyle::default()
                    .column()
                    .relative()
                    .width_percent(1.0)
                    .flex_grow(1.0 - r)
                    .flex_basis(px(0.0))
                    .min_size(tail_min.width, tail_min.height),
            ),
        };
        let _ = window.set_layout_style(nodes.head_slot, head_layout);
        let _ = window.set_layout_style(nodes.sash, sash_layout);
        let _ = window.set_layout_style(nodes.tail_slot, tail_layout);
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
        self.sync_dismissed_popover(window, reactive, host);

        let detach_requests: Vec<(PaneId, DetachDragRequest)> =
            std::mem::take(&mut *self.detach_requests.borrow_mut());
        for (pane_id, req) in detach_requests {
            self.begin_detach_drag(pane_id, req, window, reactive, host);
        }

        let pointer_events: Vec<StagePointerEvent> =
            std::mem::take(&mut *self.pointer_events.borrow_mut());
        for ev in pointer_events {
            match ev {
                StagePointerEvent::SashDown {
                    split_id,
                    position,
                    modifiers,
                } => {
                    if self.drag.sash_drag.is_some()
                        || self.drag.pane_drag.is_some()
                        || self.drag_state.phase.is_visual_active()
                    {
                        self.finalize_drag_immediate(window, reactive, host);
                    }
                    self.finalize_lifecycle_immediate(window, reactive, host);
                    self.begin_sash_drag(split_id, position, modifiers, window, reactive, host);
                }
                StagePointerEvent::PointerMove {
                    position,
                    modifiers,
                } => {
                    if self.drag.sash_drag.is_some() {
                        self.update_sash_drag(position, modifiers, window, reactive, host);
                    } else if self.drag.pane_drag.is_some() {
                        self.update_pane_drag(position, window, reactive, host);
                    }
                }
                StagePointerEvent::PointerUp {
                    position,
                    modifiers,
                } => {
                    if self.drag.sash_drag.is_some() {
                        self.update_sash_drag(position, modifiers, window, reactive, host);
                        self.finish_sash_drag(window);
                    } else if self.drag.pane_drag.is_some() {
                        self.update_pane_drag(position, window, reactive, host);
                        self.finish_pane_drag(window, reactive, registry, host, warm_cache);
                    }
                }
                StagePointerEvent::ShiftModifierChanged(snap_enabled) => {
                    if self.drag.sash_drag.is_some() {
                        self.update_sash_drag_modifiers(snap_enabled, window, reactive, host);
                    }
                }
                StagePointerEvent::PointerCancel | StagePointerEvent::Escape => {
                    if self.drag.sash_drag.is_some() {
                        self.cancel_sash_drag(window, reactive, host);
                    } else if self.drag.pane_drag.is_some() {
                        self.cancel_pane_drag(window, reactive, host);
                    } else if self.active_popover.is_some() {
                        self.close_active_popover(window, reactive, host);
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
                ChromeAction::ToggleSplitMenu { pane_id } => {
                    self.open_split_menu(&pane_id, window, reactive, host);
                }
                ChromeAction::SplitPane {
                    pane_id,
                    orientation,
                    placement,
                } => {
                    let mut env = StageEnv::new(window, reactive, registry, host);
                    self.split_pane(&pane_id, orientation, placement, &mut env, warm_cache);
                }
                ChromeAction::PopoverDismissed { popup_id } => {
                    self.handle_popover_dismissed(popup_id);
                }
                ChromeAction::ToggleMaximize { pane_id } => {
                    self.toggle_maximize(&pane_id, window, reactive, host);
                }
                ChromeAction::ClosePane { pane_id } => {
                    self.close_pane(&pane_id, window, reactive, host, warm_cache);
                }
                ChromeAction::BeginPaneDrag { pane_id, start_pos } => {
                    let handle_active = self
                        .panes
                        .get(&pane_id)
                        .is_some_and(|p| window.pointer_capture() == Some(p.chrome.drag_handle));
                    if handle_active {
                        self.begin_pane_drag(
                            DragOrigin::Pane(pane_id),
                            start_pos,
                            window,
                            reactive,
                            host,
                        );
                    }
                }
            }
        }

        let pane_ids: Vec<PaneId> = self.panes.keys().cloned().collect();
        for pid in pane_ids {
            let (retry, action_ids) = self.panes.get(&pid).map_or((false, Vec::new()), |p| {
                (
                    std::mem::replace(&mut *p.retry_requested.borrow_mut(), false),
                    std::mem::take(&mut *p.action_requested.borrow_mut()),
                )
            });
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
                    missing_tab_policy: self.missing_tab_policy,
                    detach_sink: Rc::clone(&self.detach_requests),
                };
                if retry {
                    widget.retry(&mut ctx);
                }
                for action_id in action_ids {
                    widget.on_surface_action(action_id, &mut ctx);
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

        self.tick_drag_animations(window, reactive, host);
        self.tick_lifecycle_animations(window, reactive, host);

        self.flush_follow_hub(window, reactive, host);
    }

    pub fn refresh_theme_or_locale(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        self.close_active_popover_immediate(window, reactive, host);
        let stage_theme = host.current_theme(reactive);
        window.set_clear_color(stage_theme.palette.canvas);
        let active_gallery_pane = self.gallery.active_pane().cloned();
        let gallery_animating = self.gallery.phase().is_animating();
        let hoisted_drag_pane = self.drag_state.hoisted_pane.clone();
        let pane_ids: Vec<PaneId> = self.panes.keys().cloned().collect();
        for pid in pane_ids {
            let mut outbox = WidgetOutbox::default();
            if let Some(pane) = self.panes.get_mut(&pid) {
                let theme = host.current_theme(reactive);
                let mut ui = UiContext::new(window, Arc::clone(&theme));
                pane.chrome.refresh_theme_or_locale(&mut ui, &host.language);
                if gallery_animating && active_gallery_pane.as_ref() == Some(&pid) {
                    pane.chrome.set_morph_surface(&mut ui, true);
                } else if hoisted_drag_pane.as_ref() == Some(&pid) {
                    pane.chrome.set_floating_drag_surface(&mut ui, true);
                } else if matches!(
                    self.lifecycle.entering.get(&pid),
                    Some(EnteringPane {
                        phase: EnteringPhaseState::FadingIn { .. }
                    })
                ) {
                    pane.chrome.set_transition_surface(&mut ui, true);
                }
                pane.surface.refresh_presentation(&mut ui, &host.language);
                if let Some(widget) = pane.widget.as_mut() {
                    let mut ctx = WidgetContext {
                        ui,
                        reactive,
                        host,
                        scope: pane.scope,
                        pane_id: pane.id.clone(),
                        instance_id: pane.instance_id,
                        surface: &mut pane.surface,
                        outbox: &mut outbox,
                        missing_tab_policy: self.missing_tab_policy,
                        detach_sink: Rc::clone(&self.detach_requests),
                    };
                    widget.on_theme_or_locale(&mut ctx);
                } else {
                    pane.chrome.render_empty_body(&mut ui, &host.language);
                }
            }
            self.handle_pane_outbox(&pid, outbox, window, reactive, host);
        }
        let closing_ids: Vec<PaneId> = self.lifecycle.closing.keys().cloned().collect();
        for pid in closing_ids {
            if let Some(closing) = self.lifecycle.closing.get_mut(&pid)
                && let Some(pane) = closing.runtime.as_mut()
            {
                let theme = host.current_theme(reactive);
                let mut ui = UiContext::new(window, Arc::clone(&theme));
                pane.chrome.refresh_theme_or_locale(&mut ui, &host.language);
                pane.chrome.set_transition_surface(&mut ui, true);
                pane.surface.refresh_presentation(&mut ui, &host.language);
                let mut outbox = WidgetOutbox::default();
                if let Some(widget) = pane.widget.as_mut() {
                    let mut ctx = WidgetContext {
                        ui,
                        reactive,
                        host,
                        scope: pane.scope,
                        pane_id: pane.id.clone(),
                        instance_id: pane.instance_id,
                        surface: &mut pane.surface,
                        outbox: &mut outbox,
                        missing_tab_policy: self.missing_tab_policy,
                        detach_sink: Rc::clone(&self.detach_requests),
                    };
                    widget.on_theme_or_locale(&mut ctx);
                } else {
                    pane.chrome.render_empty_body(&mut ui, &host.language);
                }
            }
        }
        if self.gallery.phase().is_active() {
            self.gallery_needs_refresh = true;
        }
        {
            let theme = host.current_theme(reactive);
            let mut ui = UiContext::new(window, theme);
            self.drop_overlay.refresh_theme(&mut ui);
            self.floating_drag.refresh_theme(&mut ui);
            self.sash_resize_overlay
                .refresh_theme_or_locale(&mut ui, &host.language);
        }
        self.rebuild_split_dom(window, reactive, host);
        let lifecycle_specs: Vec<(SplitId, SplitFlexSpec, f32)> = self
            .lifecycle
            .split_anims
            .iter()
            .map(|(&sid, s)| (sid, s.anim.spec, s.anim.current_t()))
            .collect();
        for (sid, spec, t) in lifecycle_specs {
            self.apply_split_flex_frame(spec, t, window);
            if let Some(entry) = self.lifecycle.split_anims.get_mut(&sid) {
                entry.anim.mark_applied(t);
            }
        }
        if let Some(anim) = self.drag_state.split_anim {
            self.apply_split_flex_frame(anim.spec, anim.current_t(), window);
        } else if self.drag_state.phase == PaneDragPhase::DraggingPane
            && let Some(parent_info) = &self.drag_state.original_parent
        {
            let full_side_grow = match parent_info.side {
                SplitSide::Head => parent_info.ratio.get(),
                SplitSide::Tail => 1.0 - parent_info.ratio.get(),
            };
            self.apply_split_flex_frame(
                SplitFlexSpec {
                    split_id: parent_info.split_id,
                    collapsed_side: parent_info.side,
                    orientation: parent_info.orientation,
                    full_side_grow,
                },
                1.0,
                window,
            );
        }
    }

    pub fn dehydrate_and_unmount(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> WorkspaceLayout {
        self.finalize_drag_immediate(window, reactive, host);
        self.finalize_lifecycle_immediate(window, reactive, host);
        self.cancel_gallery_immediate(window, reactive, host);
        let snapshot = self.snapshot_layout();
        self.close_active_popover_immediate(window, reactive, host);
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
                    missing_tab_policy: self.missing_tab_policy,
                    detach_sink: Rc::clone(&self.detach_requests),
                };
                if let Some(payload) = widget.dehydrate(&mut ctx) {
                    warm_cache.store(WarmKey::pane(ws_id.clone(), pane_id), payload);
                }
            }
            unmount_pane_runtime(&mut pane, window, reactive, host);
        }
        window.remove_node(self.stage_root);
        snapshot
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
                &env.host.language,
                false,
                spec.follow_group,
                can_close,
            )
        };

        let retry_requested = Rc::new(RefCell::new(false));
        let action_requested = Rc::new(RefCell::new(Vec::new()));
        let mut surface = {
            let mut ui = UiContext::new(env.window, Arc::clone(&theme));
            let mut s = WidgetSurface::mount(&mut ui, chrome.body_slot);
            let flag = Rc::clone(&retry_requested);
            s.set_retry_handler(Some(Rc::new(move || {
                *flag.borrow_mut() = true;
            })));
            let action_queue = Rc::clone(&action_requested);
            s.set_action_handler(Some(Rc::new(move |action_id| {
                action_queue.borrow_mut().push(action_id);
            })));
            s
        };

        let widget_id_str = match &spec.content {
            PaneContentSpec::Empty => None,
            PaneContentSpec::Widget { widget_id, .. } => Some(widget_id.as_str()),
        };

        let mut outbox = WidgetOutbox::default();
        let widget = widget_id_str
            .and_then(|id_str| env.registry.get_by_str(id_str))
            .map(|reg| {
                let pane_warm =
                    warm_cache.take(&WarmKey::pane(self.workspace_id.clone(), spec.id.clone()));
                let payload = MountPayload {
                    header_slot: chrome.header_slot,
                    body_slot: surface.content_slot(),
                    content: spec.content.clone(),
                    pane_warm,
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
                    missing_tab_policy: self.missing_tab_policy,
                    detach_sink: Rc::clone(&self.detach_requests),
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
            chrome.set_follow_state(
                &mut ui,
                &env.host.language,
                supports_follow,
                effective_group,
            );
            if widget.is_none() {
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
                retry_requested,
                action_requested,
            },
        );
    }

    fn handle_pane_outbox(
        &mut self,
        pane_id: &PaneId,
        outbox: WidgetOutbox,
        _window: &mut Window,
        _reactive: &mut ReactiveRuntime,
        _host: &WidgetHost,
    ) {
        if outbox.config_dirty {
            self.document_dirty = true;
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
                .filter(|p| {
                    p.follow_group == Some(broadcast.group)
                        && p.id != broadcast.origin
                        && p.accepts_follow()
                })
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
                        missing_tab_policy: self.missing_tab_policy,
                        detach_sink: Rc::clone(&self.detach_requests),
                    };
                    widget.on_follow_instrument(&broadcast.selection, &mut ctx)
                };
                outbox.publish_follow = None;
                if matches!(outcome, FollowOutcome::Accepted) {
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
        let can_close = self.panes.len() > 1;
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
        let Some(prev) = self.tree.ratio(split_id) else {
            return false;
        };
        if prev == ratio {
            return true;
        }
        self.tree.set_ratio(split_id, ratio);
        if let Some(nodes) = self.split_containers.get(&split_id) {
            let r = ratio.get();
            if let Some(mut next) = window.layout_style(nodes.head_slot) {
                next.taffy.flex_grow = r;
                let _ = window.set_layout_style(nodes.head_slot, next);
            }
            if let Some(mut next) = window.layout_style(nodes.tail_slot) {
                next.taffy.flex_grow = 1.0 - r;
                let _ = window.set_layout_style(nodes.tail_slot, next);
            }
        }
        true
    }

    fn rebuild_split_dom(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let parked_sash_split = self
            .sash_resize_overlay
            .park_before_split_dom_rebuild(window, self.hidden_park);
        let recapture_sash = self.drag.sash_drag.as_ref().and_then(|s| {
            self.split_containers
                .get(&s.split_id)
                .filter(|n| window.pointer_capture() == Some(n.sash))
                .map(|_| s.split_id)
        });
        let active_gallery_pane = self.gallery.active_pane().cloned();
        let morph_pane_layer = self.gallery.morph_pane_layer();
        let hoisted_drag_pane = self.drag_state.hoisted_pane.clone();
        let floating_pane_host = self.floating_drag.pane_host();
        self.drag_state.hoisted_target_slot = None;
        for (pid, pane) in &self.panes {
            let hoisted_in_morph = active_gallery_pane.as_ref() == Some(pid)
                && window.parent(pane.chrome.container) == Some(morph_pane_layer);
            let hoisted_in_drag = hoisted_drag_pane.as_ref() == Some(pid)
                && window.parent(pane.chrome.container) == Some(floating_pane_host);
            if !hoisted_in_morph && !hoisted_in_drag {
                let _ = window.reparent(pane.chrome.container, self.hidden_park);
            }
        }
        for closing in self.lifecycle.closing.values() {
            if let Some(pane) = &closing.runtime {
                let _ = window.reparent(pane.chrome.container, self.hidden_park);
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
            if parked_sash_split.is_some() {
                self.sash_resize_overlay
                    .deactivate_immediate(window, self.hidden_park);
            }
            if active_gallery_pane.as_ref() == Some(max_id) {
                let mut ui = UiContext::new(window, theme);
                self.gallery
                    .mount_placeholder_well(&mut ui, self.layout_root);
            } else {
                let _ = window.reparent(pane.chrome.container, self.layout_root);
            }
            window.mark_scene_dirty();
            return;
        }

        let mut pane_mins: AHashMap<PaneId, LogicalSize> = self
            .panes
            .iter()
            .map(|(id, p)| (id.clone(), p.min_size()))
            .collect();
        for (id, closing) in &self.lifecycle.closing {
            let sz = closing
                .runtime
                .as_ref()
                .map_or(LogicalSize::ZERO, PaneRuntime::min_size);
            pane_mins.insert(id.clone(), sz);
        }
        let root_clone = self.tree.root().clone();
        {
            let mut ui = UiContext::new(window, theme);
            self.mount_split_node(&mut ui, self.layout_root, &root_clone, &pane_mins);
        }
        if let Some(split_id) = parked_sash_split {
            if let Some(nodes) = self.split_containers.get(&split_id) {
                self.sash_resize_overlay.reattach_after_split_dom_rebuild(
                    window,
                    nodes.head_slot,
                    nodes.tail_slot,
                );
            } else {
                self.sash_resize_overlay
                    .deactivate_immediate(window, self.hidden_park);
            }
        }
        if let Some(split_id) = recapture_sash
            && let Some(nodes) = self.split_containers.get(&split_id)
        {
            window.capture_pointer(nodes.sash);
        }
        window.mark_scene_dirty();
    }

    fn mount_split_container(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        split_id: SplitId,
        orientation: SplitOrientation,
        ratio: SplitRatio,
        min_sizes: (LogicalSize, LogicalSize),
        pointer_events: PointerEventQueue,
    ) -> SplitContainerNodes {
        let (head_min, tail_min) = min_sizes;
        let r = ratio.get();
        let container_layout = match orientation {
            SplitOrientation::Horizontal => LayoutStyle::default()
                .row()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            SplitOrientation::Vertical => LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        };
        let container = ctx.mount_box(parent, container_layout, VisualStyle::default());

        let (head_layout, sash_layout, tail_layout, cursor) = match orientation {
            SplitOrientation::Horizontal => (
                LayoutStyle::default()
                    .column()
                    .relative()
                    .height_percent(1.0)
                    .flex_grow(r)
                    .flex_basis(px(0.0))
                    .min_size(head_min.width, head_min.height),
                LayoutStyle::default()
                    .width(px(SASH_THICKNESS_PX))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
                LayoutStyle::default()
                    .column()
                    .relative()
                    .height_percent(1.0)
                    .flex_grow(1.0 - r)
                    .flex_basis(px(0.0))
                    .min_size(tail_min.width, tail_min.height),
                Cursor::ResizeEw,
            ),
            SplitOrientation::Vertical => (
                LayoutStyle::default()
                    .column()
                    .relative()
                    .width_percent(1.0)
                    .flex_grow(r)
                    .flex_basis(px(0.0))
                    .min_size(head_min.width, head_min.height),
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(SASH_THICKNESS_PX))
                    .flex_shrink(0.0),
                LayoutStyle::default()
                    .column()
                    .relative()
                    .width_percent(1.0)
                    .flex_grow(1.0 - r)
                    .flex_basis(px(0.0))
                    .min_size(tail_min.width, tail_min.height),
                Cursor::ResizeNs,
            ),
        };

        let head_slot = ctx.mount_box(container, head_layout, VisualStyle::default());
        let accent = ctx.theme.palette.accent;
        let sash = ctx.mount_box(
            container,
            sash_layout,
            VisualStyle::default().with_radius(ctx.theme.radius.base),
        );
        ctx.set_cursor(sash, cursor);
        ctx.window.set_state_style(
            sash,
            NodeStateStyle::default()
                .with_rest(StateStyleTarget::default().with_fill(accent.with_opacity(0.0)))
                .with_hover(
                    StateStyleTarget::default().with_fill(accent.with_opacity(SASH_HOVER_OPACITY)),
                )
                .with_pressed(StateStyleTarget::default().with_fill(accent))
                .with_durations(
                    ctx.theme.motion.hover_duration_s,
                    ctx.theme.motion.press_duration_s,
                ),
        );
        ctx.set_a11y(
            sash,
            accesskit::Role::Splitter,
            SmolStr::new_static("pane splitter"),
            None,
        );
        wire_sash_pointer_down(ctx.window, sash, split_id, pointer_events);
        let tail_slot = ctx.mount_box(container, tail_layout, VisualStyle::default());

        SplitContainerNodes {
            container,
            head_slot,
            sash,
            tail_slot,
        }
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
                } else if self.drag_state.hoisted_pane.as_ref() == Some(pane_id) {
                    self.drag_state.hoisted_target_slot = Some(parent);
                } else if matches!(
                    self.lifecycle.entering.get(pane_id),
                    Some(EnteringPane {
                        phase: EnteringPhaseState::WaitingForSpace { .. }
                    })
                ) {
                    if let Some(pane) = self.panes.get(pane_id) {
                        let _ = ctx.window.reparent(pane.chrome.container, self.hidden_park);
                    }
                } else if let Some(pane) = self.panes.get(pane_id) {
                    let _ = ctx.window.reparent(pane.chrome.container, parent);
                } else if let Some(closing) = self.lifecycle.closing.get(pane_id)
                    && let Some(pane) = &closing.runtime
                {
                    let _ = ctx.window.reparent(pane.chrome.container, parent);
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
                let nodes = Self::mount_split_container(
                    ctx,
                    parent,
                    *id,
                    *orientation,
                    *ratio,
                    (head_min, tail_min),
                    Rc::clone(&self.pointer_events),
                );
                let head_slot = nodes.head_slot;
                let tail_slot = nodes.tail_slot;
                self.split_containers.insert(*id, nodes);
                self.mount_split_node(ctx, head_slot, head, pane_mins);
                self.mount_split_node(ctx, tail_slot, tail, pane_mins);
            }
        }
    }

    fn split_slot_for_pane(&self, pane_id: &PaneId) -> Option<NodeId> {
        if let Some(parent_info) = self.tree.parent_split_of(pane_id) {
            let nodes = self.split_containers.get(&parent_info.split_id)?;
            return Some(match parent_info.side {
                SplitSide::Head => nodes.head_slot,
                SplitSide::Tail => nodes.tail_slot,
            });
        }
        matches!(self.tree.root(), SplitNode::Leaf { pane_id: root_id } if root_id == pane_id)
            .then_some(self.layout_root)
    }

    fn measure_slot_extent(
        &self,
        slot: NodeId,
        orientation: SplitOrientation,
        window: &Window,
    ) -> f32 {
        let pick = |sz: LogicalSize| match orientation {
            SplitOrientation::Horizontal => sz.width.value(),
            SplitOrientation::Vertical => sz.height.value(),
        };
        window
            .node_geometry(slot)
            .map(|g| pick(g.world_rect.size))
            .filter(|&v| v > 1.0)
            .or_else(|| {
                window
                    .node_geometry(self.layout_root)
                    .map(|g| pick(g.world_rect.size))
                    .filter(|&v| v > 1.0)
            })
            .unwrap_or_else(|| pick(window.viewport()).max(1.0))
    }

    fn complete_new_pane_split(
        &mut self,
        target: &PaneId,
        orientation: SplitOrientation,
        placement: SplitPlacement,
        new_spec: PaneSpec,
        env: &mut StageEnv<'_>,
        warm_cache: &mut WorkspaceWarmCache,
    ) -> Option<PaneId> {
        if !self.panes.contains_key(target) {
            return None;
        }
        let new_id = new_spec.id.clone();
        let was_maximized = self.maximized.is_some();
        if was_maximized {
            self.finalize_lifecycle_immediate(env.window, env.reactive, env.host);
            self.maximized = None;
            let theme = env.host.current_theme(env.reactive);
            let mut ui = UiContext::new(env.window, theme);
            for pane in self.panes.values_mut() {
                pane.chrome
                    .set_maximized(&mut ui, &env.host.language, false);
            }
            self.tree
                .split_pane(target, orientation, placement, new_id.clone())?;
            self.mount_pane_spec(env, new_spec, warm_cache, true);
            self.sync_close_buttons(env.window, env.reactive, env.host);
            self.rebuild_split_dom(env.window, env.reactive, env.host);
            self.document_dirty = true;
            return Some(new_id);
        }

        let parent_slot = self.split_slot_for_pane(target)?;
        let extent_logical = self.measure_slot_extent(parent_slot, orientation, env.window);
        let new_split_id = self
            .tree
            .split_pane(target, orientation, placement, new_id.clone())?;
        self.mount_pane_spec(env, new_spec, warm_cache, true);
        self.sync_close_buttons(env.window, env.reactive, env.host);

        let animate = !env.window.reduce_motion();
        self.splice_new_split_dom_into(
            parent_slot,
            target,
            &new_id,
            new_split_id,
            orientation,
            placement,
            !animate,
            env.window,
            env.reactive,
            env.host,
        );

        if animate {
            let new_side = match placement {
                SplitPlacement::Before => SplitSide::Head,
                SplitPlacement::After => SplitSide::Tail,
            };
            let now_s = env.window.clock_s();
            let dpr = env.window.scale().value().max(1.0);
            let mut anim = SplitFlexAnim::new(
                SplitFlexSpec {
                    split_id: new_split_id,
                    collapsed_side: new_side,
                    orientation,
                    full_side_grow: 0.5,
                },
                1.0,
                0.0,
                now_s,
                false,
            );
            let (init_t, _) = anim.sample_with_extent(now_s, false, extent_logical * dpr);
            self.apply_split_flex_frame(anim.spec, init_t, env.window);
            self.lifecycle.split_anims.insert(
                new_split_id,
                LifecycleSplitAnim {
                    anim,
                    kind: SplitAnimKind::Expanding,
                    container_extent_logical: extent_logical,
                },
            );
            self.lifecycle.entering.insert(
                new_id.clone(),
                EnteringPane {
                    phase: EnteringPhaseState::WaitingForSpace {
                        split_id: new_split_id,
                    },
                },
            );
        } else {
            let ancestors = self.tree.ancestor_splits_of_split(new_split_id);
            self.sync_ancestor_split_min_sizes(&ancestors, env.window);
        }

        self.document_dirty = true;
        Some(new_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn splice_new_split_dom_into(
        &mut self,
        parent_slot: NodeId,
        target_pane: &PaneId,
        new_pane: &PaneId,
        new_split_id: SplitId,
        orientation: SplitOrientation,
        placement: SplitPlacement,
        mount_new_immediately: bool,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let target_min = self.pane_min_size_or_zero(target_pane);
        let new_min = self.pane_min_size_or_zero(new_pane);
        let (head_min, tail_min) = match placement {
            SplitPlacement::Before => (new_min, target_min),
            SplitPlacement::After => (target_min, new_min),
        };
        let theme = host.current_theme(reactive);
        let nodes = {
            let mut ui = UiContext::new(window, theme);
            Self::mount_split_container(
                &mut ui,
                parent_slot,
                new_split_id,
                orientation,
                SplitRatio::HALF,
                (head_min, tail_min),
                Rc::clone(&self.pointer_events),
            )
        };
        let (existing_slot, new_slot) = match placement {
            SplitPlacement::Before => (nodes.tail_slot, nodes.head_slot),
            SplitPlacement::After => (nodes.head_slot, nodes.tail_slot),
        };
        let target_parked = matches!(
            self.lifecycle.entering.get(target_pane),
            Some(EnteringPane {
                phase: EnteringPhaseState::WaitingForSpace { .. }
            })
        );
        if !target_parked && let Some(pane) = self.panes.get(target_pane) {
            let _ = window.reparent(pane.chrome.container, existing_slot);
        }
        if mount_new_immediately && let Some(pane) = self.panes.get(new_pane) {
            let _ = window.reparent(pane.chrome.container, new_slot);
        }
        self.split_containers.insert(new_split_id, nodes);
    }

    fn splice_collapse_split_dom(
        &mut self,
        split_id: SplitId,
        collapsed_side: SplitSide,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let dead_nested = self
            .tree
            .collect_split_ids_in_side(split_id, collapsed_side);
        let ancestors = self.tree.ancestor_splits_of_split(split_id);
        self.sash_resize_overlay
            .handle_split_removed(window, self.hidden_park, split_id);
        for &nested_id in &dead_nested {
            self.sash_resize_overlay
                .handle_split_removed(window, self.hidden_park, nested_id);
        }
        for nested_id in dead_nested {
            self.split_containers.remove(&nested_id);
            self.lifecycle.split_anims.remove(&nested_id);
        }
        if let Some(nodes) = self.split_containers.remove(&split_id) {
            let parent_slot = window.parent(nodes.container);
            let surviving_slot = match collapsed_side {
                SplitSide::Head => nodes.tail_slot,
                SplitSide::Tail => nodes.head_slot,
            };
            let survivors = window.children(surviving_slot);
            if let Some(ps) = parent_slot {
                for child in survivors {
                    let _ = window.reparent(child, ps);
                }
            }
            window.remove_node(nodes.container);
        }
        if let Some(removed_leaves) = self.tree.collapse_split_side(split_id, collapsed_side) {
            for dead_id in removed_leaves {
                if let Some(mut closing) = self.lifecycle.closing.remove(&dead_id)
                    && let Some(mut runtime) = closing.runtime.take()
                {
                    unmount_pane_runtime(&mut runtime, window, reactive, host);
                }
            }
        }
        self.sync_ancestor_split_min_sizes(&ancestors, window);
    }

    fn sync_ancestor_split_min_sizes(&self, ancestors: &[SplitId], window: &mut Window) {
        for &anc_id in ancestors {
            if self.lifecycle.split_anims.contains_key(&anc_id)
                || self
                    .drag_state
                    .split_anim
                    .is_some_and(|a| a.spec.split_id == anc_id)
            {
                continue;
            }
            let Some(nodes) = self.split_containers.get(&anc_id) else {
                continue;
            };
            let Some((_, head_min, tail_min)) = self.tree.split_children_min_sizes(
                anc_id,
                &|pid| self.pane_min_size_or_zero(pid),
                SASH_THICKNESS_PX,
            ) else {
                continue;
            };
            if let Some(mut ls) = window.layout_style(nodes.head_slot) {
                ls = ls.min_size(head_min.width, head_min.height);
                let _ = window.set_layout_style(nodes.head_slot, ls);
            }
            if let Some(mut ls) = window.layout_style(nodes.tail_slot) {
                ls = ls.min_size(tail_min.width, tail_min.height);
                let _ = window.set_layout_style(nodes.tail_slot, ls);
            }
        }
    }

    fn reveal_entering_pane(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let Some(slot) = self.split_slot_for_pane(pane_id) else {
            return;
        };
        let Some(pane_container) = self.panes.get(pane_id).map(|p| p.chrome.container) else {
            return;
        };
        let _ = window.reparent(pane_container, slot);
        if window.reduce_motion() {
            clear_pane_transition_motion(window, pane_container);
            self.lifecycle.entering.remove(pane_id);
            return;
        }
        let theme = host.current_theme(reactive);
        {
            let mut ui = UiContext::new(window, theme);
            if let Some(pane) = self.panes.get(pane_id) {
                pane.chrome.set_transition_surface(&mut ui, true);
            }
        }
        let handles = start_pane_enter_motion(window, pane_container);
        self.lifecycle.entering.insert(
            pane_id.clone(),
            EnteringPane {
                phase: EnteringPhaseState::FadingIn { handles },
            },
        );
    }

    fn tick_lifecycle_animations(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        if !self.lifecycle.is_active() {
            return;
        }
        let now_s = window.clock_s();
        let reduce = window.reduce_motion();
        let dpr = window.scale().value().max(1.0);

        let split_ids: Vec<SplitId> = self.lifecycle.split_anims.keys().copied().collect();
        let mut finished_expanding: Vec<SplitId> = Vec::new();
        let mut finished_collapsing: Vec<(SplitId, SplitSide)> = Vec::new();
        for sid in split_ids {
            let Some(mut entry) = self.lifecycle.split_anims.remove(&sid) else {
                continue;
            };
            let live_extent = self
                .split_containers
                .get(&sid)
                .map_or(entry.container_extent_logical, |n| {
                    self.measure_slot_extent(n.container, entry.anim.spec.orientation, window)
                });
            entry.container_extent_logical = live_extent;
            let (t, needs_apply) = entry
                .anim
                .sample_with_extent(now_s, reduce, live_extent * dpr);
            let done = entry.anim.is_finished();
            if needs_apply {
                self.apply_split_flex_frame(entry.anim.spec, t, window);
            }
            if done {
                match entry.kind {
                    SplitAnimKind::Expanding => finished_expanding.push(sid),
                    SplitAnimKind::Collapsing => {
                        finished_collapsing.push((sid, entry.anim.spec.collapsed_side));
                    }
                }
            } else {
                self.lifecycle.split_anims.insert(sid, entry);
            }
        }

        for sid in finished_expanding {
            self.restore_split_slot_styles(sid, window);
            let ancestors = self.tree.ancestor_splits_of_split(sid);
            self.sync_ancestor_split_min_sizes(&ancestors, window);
        }

        let mut need_reconcile = false;
        for (sid, collapsed_side) in finished_collapsing {
            self.splice_collapse_split_dom(sid, collapsed_side, window, reactive, host);
            need_reconcile = true;
        }

        let to_reveal: Vec<PaneId> = self
            .lifecycle
            .entering
            .iter()
            .filter_map(|(pid, e)| {
                let EnteringPhaseState::WaitingForSpace { split_id } = e.phase else {
                    return None;
                };
                let ready = match self.lifecycle.split_anims.get(&split_id) {
                    Some(entry) if entry.kind == SplitAnimKind::Expanding => {
                        entry.anim.current_t() <= SPLIT_ENTER_REVEAL_THRESHOLD_T
                    }
                    Some(entry) if entry.kind == SplitAnimKind::Collapsing => {
                        entry.anim.current_t() >= 1.0 - SPLIT_ENTER_REVEAL_THRESHOLD_T
                    }
                    _ => self.tree.parent_split_of(pid).is_none_or(|p| {
                        p.split_id != split_id
                            || p.sibling_leaf.as_ref().is_none_or(|sib| {
                                !matches!(
                                    self.lifecycle.closing.get(sib),
                                    Some(ClosingPane {
                                        phase: ClosingPhaseState::FadingOut { .. },
                                        ..
                                    })
                                )
                            })
                    }),
                };
                ready.then(|| pid.clone())
            })
            .collect();
        for pid in to_reveal {
            self.reveal_entering_pane(&pid, window, reactive, host);
        }

        let finished_entering: Vec<PaneId> = self
            .lifecycle
            .entering
            .iter()
            .filter_map(|(pid, e)| {
                let EnteringPhaseState::FadingIn { handles } = e.phase else {
                    return None;
                };
                (reduce || handles_finished(window, handles)).then(|| pid.clone())
            })
            .collect();
        if !finished_entering.is_empty() {
            let theme = host.current_theme(reactive);
            for pid in finished_entering {
                self.lifecycle.entering.remove(&pid);
                if let Some(pane) = self.panes.get(&pid) {
                    clear_pane_transition_motion(window, pane.chrome.container);
                    let mut ui = UiContext::new(window, Arc::clone(&theme));
                    pane.chrome.set_transition_surface(&mut ui, false);
                }
            }
        }

        let finished_fading_out: Vec<PaneId> = self
            .lifecycle
            .closing
            .iter()
            .filter_map(|(pid, c)| {
                let ClosingPhaseState::FadingOut { handles } = c.phase else {
                    return None;
                };
                (reduce || handles_finished(window, handles)).then(|| pid.clone())
            })
            .collect();
        for pid in finished_fading_out {
            if let Some(closing) = self.lifecycle.closing.get_mut(&pid) {
                if let Some(mut runtime) = closing.runtime.take() {
                    unmount_pane_runtime(&mut runtime, window, reactive, host);
                }
                closing.phase = ClosingPhaseState::FadedOut;
                need_reconcile = true;
            }
        }

        if need_reconcile {
            self.reconcile_ready_collapses(window, reactive, host);
        }
    }

    fn reconcile_ready_collapses(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        let now_s = window.clock_s();
        let reduce = window.reduce_motion();
        let dpr = window.scale().value().max(1.0);
        loop {
            let ready = find_ready_collapses(
                &self.tree,
                &|id| self.panes.contains_key(id),
                &|id| {
                    matches!(
                        self.lifecycle.closing.get(id),
                        Some(ClosingPane {
                            phase: ClosingPhaseState::FadingOut { .. },
                            ..
                        })
                    )
                },
                &|sid, side| {
                    self.lifecycle.split_anims.get(&sid).is_some_and(|s| {
                        s.kind == SplitAnimKind::Collapsing && s.anim.spec.collapsed_side == side
                    })
                },
            );
            if ready.is_empty() {
                break;
            }
            let mut collapsed_immediately = false;
            for item in ready {
                let dead_nested = self
                    .tree
                    .collect_split_ids_in_side(item.split_id, item.collapsed_side);
                for nested_id in dead_nested {
                    self.lifecycle.split_anims.remove(&nested_id);
                }
                if let Some(existing) = self.lifecycle.split_anims.get_mut(&item.split_id)
                    && existing.anim.spec.collapsed_side == item.collapsed_side
                {
                    existing.anim.retarget(1.0, now_s, reduce);
                    existing.kind = SplitAnimKind::Collapsing;
                    let ext_phys = existing.container_extent_logical * dpr;
                    let (t, needs) = existing.anim.sample_with_extent(now_s, reduce, ext_phys);
                    let spec = existing.anim.spec;
                    let done = existing.anim.is_finished();
                    if needs {
                        self.apply_split_flex_frame(spec, t, window);
                    }
                    if done {
                        self.lifecycle.split_anims.remove(&item.split_id);
                        self.splice_collapse_split_dom(
                            item.split_id,
                            item.collapsed_side,
                            window,
                            reactive,
                            host,
                        );
                        collapsed_immediately = true;
                    }
                    continue;
                }
                let Some(nodes) = self.split_containers.get(&item.split_id) else {
                    self.splice_collapse_split_dom(
                        item.split_id,
                        item.collapsed_side,
                        window,
                        reactive,
                        host,
                    );
                    collapsed_immediately = true;
                    continue;
                };
                let side_slot = match item.collapsed_side {
                    SplitSide::Head => nodes.head_slot,
                    SplitSide::Tail => nodes.tail_slot,
                };
                let container = nodes.container;
                let current_side_grow = window
                    .layout_style(side_slot)
                    .map(|ls| {
                        if ls.is_display_none() {
                            0.0
                        } else {
                            ls.taffy.flex_grow
                        }
                    })
                    .unwrap_or_else(|| {
                        let r = self.tree.ratio(item.split_id).map_or(0.5, SplitRatio::get);
                        match item.collapsed_side {
                            SplitSide::Head => r,
                            SplitSide::Tail => 1.0 - r,
                        }
                    });
                if reduce || current_side_grow <= 0.005 {
                    self.lifecycle.split_anims.remove(&item.split_id);
                    self.splice_collapse_split_dom(
                        item.split_id,
                        item.collapsed_side,
                        window,
                        reactive,
                        host,
                    );
                    collapsed_immediately = true;
                    continue;
                }
                let extent_logical = self.measure_slot_extent(container, item.orientation, window);
                let mut anim = SplitFlexAnim::new(
                    SplitFlexSpec {
                        split_id: item.split_id,
                        collapsed_side: item.collapsed_side,
                        orientation: item.orientation,
                        full_side_grow: current_side_grow.clamp(0.01, 0.99),
                    },
                    0.0,
                    1.0,
                    now_s,
                    reduce,
                );
                let (init_t, needs) = anim.sample_with_extent(now_s, reduce, extent_logical * dpr);
                if needs {
                    self.apply_split_flex_frame(anim.spec, init_t, window);
                }
                if anim.is_finished() {
                    self.splice_collapse_split_dom(
                        item.split_id,
                        item.collapsed_side,
                        window,
                        reactive,
                        host,
                    );
                    collapsed_immediately = true;
                } else {
                    self.lifecycle.split_anims.insert(
                        item.split_id,
                        LifecycleSplitAnim {
                            anim,
                            kind: SplitAnimKind::Collapsing,
                            container_extent_logical: extent_logical,
                        },
                    );
                }
            }
            if !collapsed_immediately {
                break;
            }
        }
    }

    fn finalize_lifecycle_immediate(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        host: &WidgetHost,
    ) {
        if !self.lifecycle.is_active() {
            return;
        }
        let closing_entries: Vec<(PaneId, ClosingPane<PaneRuntime>)> =
            self.lifecycle.closing.drain().collect();
        for (_, mut closing) in closing_entries {
            if let Some(mut runtime) = closing.runtime.take() {
                unmount_pane_runtime(&mut runtime, window, reactive, host);
            }
        }
        let entering_ids: Vec<PaneId> = self.lifecycle.entering.drain().map(|(id, _)| id).collect();
        if !entering_ids.is_empty() {
            let theme = host.current_theme(reactive);
            for pid in entering_ids {
                if let Some(pane) = self.panes.get(&pid) {
                    clear_pane_transition_motion(window, pane.chrome.container);
                    let mut ui = UiContext::new(window, Arc::clone(&theme));
                    pane.chrome.set_transition_surface(&mut ui, false);
                }
            }
        }
        self.lifecycle.split_anims.clear();
        let live_panes = &self.panes;
        let _ = self.tree.prune_leaves(&|id| !live_panes.contains_key(id));
        self.rebuild_split_dom(window, reactive, host);
    }
}

fn unmount_pane_runtime(
    pane: &mut PaneRuntime,
    window: &mut Window,
    reactive: &mut ReactiveRuntime,
    host: &WidgetHost,
) {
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
            missing_tab_policy: FollowMissingTabPolicy::PreviewSlot,
            detach_sink: Rc::new(RefCell::new(Vec::new())),
        };
        widget.unmount(&mut ctx);
    }
    window.remove_node(pane.chrome.container);
    reactive.dispose_scope(pane.scope);
}

fn wire_sash_pointer_down(
    window: &mut Window,
    sash: NodeId,
    split_id: SplitId,
    queue: PointerEventQueue,
) {
    window.on_event(sash, EventPhase::Target, move |ev, win| {
        if let RoutedEvent::PointerDown {
            position,
            button: PointerButton::Primary,
            modifiers,
            ..
        } = ev.event
        {
            win.capture_pointer(sash);
            queue.borrow_mut().push(StagePointerEvent::SashDown {
                split_id,
                position,
                modifiers,
            });
            return Propagation::Stop;
        }
        Propagation::Continue
    });
}

fn wire_stage_pointer_events(window: &mut Window, stage_root: NodeId, queue: PointerEventQueue) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerMove {
                position,
                modifiers,
            } => {
                queue.borrow_mut().push(StagePointerEvent::PointerMove {
                    position,
                    modifiers,
                });
                Propagation::Continue
            }
            RoutedEvent::PointerUp {
                position,
                modifiers,
                ..
            } => {
                queue.borrow_mut().push(StagePointerEvent::PointerUp {
                    position,
                    modifiers,
                });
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
            RoutedEvent::KeyDown {
                key: KeyCode::ShiftLeft | KeyCode::ShiftRight,
                repeat: false,
                ..
            } => {
                queue
                    .borrow_mut()
                    .push(StagePointerEvent::ShiftModifierChanged(true));
                Propagation::Continue
            }
            RoutedEvent::KeyUp {
                key: KeyCode::ShiftLeft | KeyCode::ShiftRight,
                modifiers,
            } => {
                queue
                    .borrow_mut()
                    .push(StagePointerEvent::ShiftModifierChanged(
                        modifiers.contains(Modifiers::SHIFT),
                    ));
                Propagation::Continue
            }
            _ => Propagation::Continue,
        },
    ));
    let h1 = Rc::clone(&handler);
    window.on_event(stage_root, EventPhase::Target, move |ev, _| {
        (h1.borrow_mut())(ev)
    });
    window.on_event(stage_root, EventPhase::Capture, move |ev, _| {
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
    widget_defaults: Arc<WidgetDefaultsStore>,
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
        if !document.widget_defaults.is_empty() {
            host.widget_defaults
                .load_from(document.widget_defaults.clone());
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
            widget_defaults: Arc::clone(&host.widget_defaults),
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

    pub fn active_referenced_venues(&self) -> VenueMask {
        self.active_stage.referenced_venues()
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
            widget_defaults: self.widget_defaults.snapshot(),
        }
    }

    pub fn add_workspace(
        &mut self,
        name: impl Into<SmolStr>,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        registry: &WidgetRegistry,
        host: &WidgetHost,
    ) -> Result<WorkspaceId, WorkspaceNameError> {
        let name = validate_workspace_name(name.into().as_str())?;
        if self.entries.iter().any(|e| e.name == name) {
            return Err(WorkspaceNameError::Taken);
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
    ) -> Result<bool, WorkspaceNameError> {
        let validated = validate_workspace_name(new_name)?;
        if self
            .entries
            .iter()
            .any(|e| e.name == validated && &e.id != id)
        {
            return Err(WorkspaceNameError::Taken);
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

    pub fn is_dragging(&self) -> bool {
        self.active_stage.is_dragging()
    }

    pub const fn is_drag_visual_active(&self) -> bool {
        self.active_stage.is_drag_visual_active()
    }

    pub fn is_animating(&self, window: &Window) -> bool {
        self.active_stage.is_animating(window)
    }

    pub fn drag_state(&self, window: &Window) -> PaneDragStateSnapshot {
        self.active_stage.drag_state(window)
    }

    pub fn lifecycle_state(&self) -> PaneLifecycleSnapshot {
        self.active_stage.lifecycle_state()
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

    pub fn detach_and_split(
        &mut self,
        source_pane: &PaneId,
        token: &str,
        target_pane: &PaneId,
        zone: DockZone,
        env: &mut StageEnv<'_>,
    ) -> Option<PaneId> {
        let id = self.active_stage.detach_and_split(
            source_pane,
            token,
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

    pub fn detach_and_merge(
        &mut self,
        source_pane: &PaneId,
        token: &str,
        target_pane: &PaneId,
        drop_pos: LogicalPoint,
        env: &mut StageEnv<'_>,
    ) -> bool {
        let ok = self.active_stage.detach_and_merge(
            source_pane,
            token,
            target_pane,
            drop_pos,
            env,
            &mut self.warm_cache,
        );
        if ok && self.active_stage.take_document_dirty() {
            self.emit_save();
        }
        ok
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
