mod a11y;
mod animation;
#[cfg(feature = "automation")]
mod automation;
mod canvas_text;
#[cfg(feature = "hud")]
mod debug;
mod event_queue;
pub(crate) mod focus;
mod frame;
pub mod frame_hook;
mod geometry;
mod inherit;
mod input;
mod invalidate;
pub(crate) mod popup;
mod probe;
mod resources;
pub(crate) mod scroll;
mod signal_api;
mod style_pass;
mod text_edit_api;
mod text_pass;
pub(crate) use text_pass::with_editable_parley;
mod timer;
mod virtual_list;
mod window_set;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use frame_hook::{FrameHookTrigger, FrameHookTriggers};
pub(crate) use input::refresh_hover_under_pointer;

#[cfg(feature = "hud")]
use crate::debug_hud::DebugHudState;
use crate::{
    error::EngineError,
    event::{
        Action, ActionSource, Event, InputEvent, InputOutcome, KeyBinding, KeyCode, KeyState,
        Modifiers, PointerButton,
    },
    focus::FocusState,
    interaction::{
        ActionCtx, AnimationHandle, AnimationId, AnimationSpec, AnimationTarget, DragInfo,
        DragState, InputThresholds, ItemAlign, ScrollConfig, ScrollHandle, ScrollState,
        VirtualList, VirtualListConfig, VirtualListState,
    },
    layout::hit_test::HitResult,
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize},
    node::{
        builder::NodeBuilder,
        dependency::DependencyGraph,
        id::NodeId,
        signal::{Signal, SignalId, SignalRef, SignalScope, StateStore, Transient},
    },
    paint::{color::Color, style::Cursor},
    platform::dispatcher::{Dispatcher, UserTask},
    popup::{
        Anchor, DismissOutcome, DismissReason, PopupA11y, PopupDismiss, PopupError, PopupId,
        PopupRect, PopupSpec, PopupStackSnapshot, PopupState,
    },
    resources::{
        DecodeState, ImageDiagnostic, PendingResource, ResourceCache, ResourceId, ResourceImage,
    },
    window::{FrameOutcome, FramePresentation, FrameTicket, Window, WindowId, WindowOptions},
};

const A11Y_DIAGNOSTIC_CAPACITY: usize = 64;
const A11Y_THROTTLE: std::time::Duration = std::time::Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StylePassReport {
    pub evaluated: usize,
    pub layout_dirty: bool,
    pub paint_dirty: bool,
    pub wake_requested: bool,
    pub follow_up: bool,
    pub text_evaluated: usize,
    pub text_changed: usize,
    pub canvas_evaluated: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoveOutcome {
    pub removed_nodes: usize,
    pub scoped_key_bindings: usize,
    pub timers: usize,
    pub animations: usize,
    pub released_values: usize,
}

pub struct App {
    store: StateStore,
    graph: DependencyGraph,
    window_set: window_set::WindowSet,
    wake_requested: bool,
    runtime: tokio::runtime::Handle,
    text_runtime: text_pass::TextRuntime,

    resources: ResourceCache,
    pending_resource_results: Vec<(PendingResource, DecodeState)>,
    geometry: crate::paint::geometry_store::GeometryStore,

    image_diagnostics: Vec<ImageDiagnostic>,

    dispatcher: Arc<Dispatcher>,
    input_state: input::InputState,

    frame_hook: Option<Box<dyn FnMut(&mut App)>>,
    frame_hook_triggers: FrameHookTriggers,
    frame_hook_active: FrameHookTriggers,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    frame_hook_invocations: u64,

    clock: Instant,
    frame_time: Instant,
    clock_live: bool,
    animation_state: animation::AnimationState,
    a11y_state: a11y::A11yState,

    #[cfg(feature = "hud")]
    debug_hud: ahash::HashMap<WindowId, DebugHudState>,
    batch_depth: u32,
    batch_wake: bool,
    frame_requests: u64,
    #[cfg(feature = "test-support")]
    signal_write_calls: u64,
}

#[derive(Clone, Copy, Debug)]
struct ClickRecord {
    window: WindowId,
    node: Option<NodeId>,
    button: PointerButton,
    position: LogicalPoint,
    at: Instant,
    count: u8,
}

struct ScopedKeyBinding {
    window: WindowId,
    scope: NodeId,
    binding: KeyBinding,
}

struct AnimationSlot {
    id: u32,
    window: WindowId,
    track: AnimationTrack,
    start: Instant,
    curve: crate::interaction::MotionCurve,
    handoff: Option<crate::render::motion::MotionBinding>,
    owner: Option<SignalScope>,
    handle: Option<AnimationHandle>,
}

enum AnimationTrack {
    Node {
        node: NodeId,
        target: AnimationTarget,
        from: AnimatedFrom,
    },
    Progress {
        nodes: Vec<NodeId>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum AnimatedFrom {
    Opacity(f32),
    Fill(Option<Color>),
    Border(Option<Color>),
    Foreground(Option<Color>),
    Length(LogicalPx),
    Translate(crate::math::LogicalPoint),
    Scale(crate::math::Vec2),
    Rotate(f32),
}

impl AnimationTrack {
    fn same_target(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Node {
                    node: left_node,
                    target: left_target,
                    ..
                },
                Self::Node {
                    node: right_node,
                    target: right_target,
                    ..
                },
            ) => left_node == right_node && left_target.property() == right_target.property(),
            (Self::Progress { nodes: left }, Self::Progress { nodes: right }) => left == right,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnimationEndKind {
    Finished,
    Cancelled,
    Replaced,
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorHandoffBoundary {
    GeometryNode,
    MissingChunk,
    Invalidated,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorHandoffBoundaryCounts {
    pub geometry_node: u32,
    pub missing_chunk: u32,
    pub invalidated: u32,
}

impl ColorHandoffBoundaryCounts {
    pub(crate) fn record(&mut self, boundary: ColorHandoffBoundary) {
        let counter = match boundary {
            ColorHandoffBoundary::GeometryNode => &mut self.geometry_node,
            ColorHandoffBoundary::MissingChunk => &mut self.missing_chunk,
            ColorHandoffBoundary::Invalidated => &mut self.invalidated,
        };
        *counter = counter.saturating_add(1);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnimationCompletion {
    pub id: AnimationId,
    pub kind: AnimationEndKind,
    pub owner: Option<SignalScope>,
    pub finished_at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimerId {
    window: WindowId,
    generation: u32,
}

impl TimerId {
    pub(crate) fn new(window: WindowId, generation: u32) -> Self {
        Self { window, generation }
    }

    #[must_use]
    pub fn window(&self) -> WindowId {
        self.window
    }

    pub(crate) fn generation(&self) -> u32 {
        self.generation
    }
}

fn default_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding {
            key: KeyCode::Tab,
            modifiers: Modifiers::empty(),
            action: Action::FocusNext,
        },
        KeyBinding {
            key: KeyCode::Tab,
            modifiers: Modifiers::SHIFT,
            action: Action::FocusPrev,
        },
        KeyBinding {
            key: KeyCode::Escape,
            modifiers: Modifiers::empty(),
            action: Action::Dismiss,
        },
    ]
}

#[derive(Clone)]
pub struct AppHandle {
    dispatcher: Arc<Dispatcher>,
    runtime: tokio::runtime::Handle,
}

impl AppHandle {
    pub fn wake(&self) {
        self.dispatcher.wake();
    }

    pub fn send(&self, task: impl FnOnce(&mut App) + Send + 'static) {
        self.dispatcher.push(UserTask::new(task));
    }

    pub fn spawn<F>(&self, future: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.runtime.spawn(future);
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Application;

impl Application {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    pub fn run(self, app: App) -> Result<(), EngineError> {
        crate::platform::native::run(app)
    }
}

impl App {
    #[must_use]
    pub fn new(runtime: tokio::runtime::Handle) -> Self {
        let dispatcher = Dispatcher::new();
        let now = Instant::now();

        Self {
            store: StateStore::with_capacity(64),
            graph: DependencyGraph::new(),
            window_set: window_set::WindowSet::new(),
            wake_requested: false,
            runtime: runtime.clone(),
            text_runtime: text_pass::TextRuntime::new(),

            resources: ResourceCache::new(runtime, Arc::clone(&dispatcher)),
            pending_resource_results: Vec::new(),
            geometry: crate::paint::geometry_store::GeometryStore::new(),

            image_diagnostics: Vec::new(),

            dispatcher,
            input_state: input::InputState::new(),
            frame_hook: None,
            frame_hook_triggers: FrameHookTriggers::NONE,
            frame_hook_active: FrameHookTriggers::NONE,
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            frame_hook_invocations: 0,

            clock: now,
            frame_time: now,
            clock_live: true,
            animation_state: animation::AnimationState::new(now),
            a11y_state: a11y::A11yState::new(),

            #[cfg(feature = "hud")]
            debug_hud: ahash::HashMap::default(),
            batch_depth: 0,
            batch_wake: false,
            frame_requests: 0,
            #[cfg(feature = "test-support")]
            signal_write_calls: 0,
        }
    }

    pub fn on_frame(&mut self, hook: impl FnMut(&mut App) + 'static) {
        resources::on_frame(self, hook)
    }

    #[must_use]
    pub fn frame_hook_installed(&self) -> bool {
        self.frame_hook.is_some()
    }

    #[must_use]
    pub fn frame_hook_triggers(&self) -> FrameHookTriggers {
        if self.frame_hook_active.is_empty() {
            self.frame_hook_triggers
        } else {
            self.frame_hook_active
        }
    }

    pub(crate) fn note_frame_hook_trigger(&mut self, trigger: FrameHookTrigger) {
        self.frame_hook_triggers.insert(trigger);
    }

    pub(crate) fn note_task_wake(&mut self) {
        self.note_frame_hook_trigger(FrameHookTrigger::AppDirty);
    }

    pub(crate) fn run_frame_hook(&mut self) {
        timer::run_due(self);
        animation::dispatch_completions(self);
        resources::run_frame_hook(self);
        let triggers = self.frame_hook_triggers.take();
        if triggers.is_empty() {
            return;
        }
        self.frame_hook_active = triggers;
        self.invoke_frame_hook();
        self.frame_hook_active = FrameHookTriggers::NONE;
    }

    fn invoke_frame_hook(&mut self) {
        #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
        {
            self.frame_hook_invocations += 1;
        }
        if let Some(mut hook) = self.frame_hook.take() {
            hook(self);
            if self.frame_hook.is_none() {
                self.frame_hook = Some(hook);
            }
        }
    }

    pub(crate) fn poll_resources(&mut self) {
        resources::poll_resources(self)
    }

    pub fn take_resource_results(&mut self) -> Vec<(PendingResource, DecodeState)> {
        resources::take_resource_results(self)
    }

    pub fn unload_resource(&mut self, id: crate::resources::ResourceId) -> bool {
        resources::unload_resource(self, id)
    }

    pub(crate) fn refresh_images(&mut self, window: WindowId) -> usize {
        resources::refresh_images(self, window)
    }

    pub(crate) fn prepare_image_variants(&mut self, window: WindowId) -> usize {
        resources::prepare_image_variants(self, window)
    }

    #[must_use]
    pub fn handle(&self) -> AppHandle {
        resources::handle(self)
    }

    pub(crate) fn dispatcher(&self) -> Arc<Dispatcher> {
        resources::dispatcher(self)
    }

    #[must_use]
    pub fn drain_events(&mut self) -> Vec<(WindowId, Event)> {
        resources::drain_events(self)
    }

    #[must_use]
    pub fn events_dropped(&self) -> u64 {
        self.input_state.events.dropped()
    }

    pub(crate) fn dispatch(&mut self, window: WindowId, event: Event) {
        resources::dispatch(self, window, event)
    }

    pub fn set_clipboard_text(&self, text: &str) -> Result<(), EngineError> {
        resources::set_clipboard_text(self, text)
    }

    pub fn clipboard_text(&self) -> Result<smol_str::SmolStr, EngineError> {
        resources::clipboard_text(self)
    }

    pub(crate) fn upload_atlas_pages(&mut self) {
        text_pass::upload_atlas_pages(self)
    }

    fn upload_glyph_page(&mut self) {
        text_pass::upload_glyph_page(self)
    }

    fn upload_color_glyph_page(&mut self) {
        text_pass::upload_color_glyph_page(self)
    }

    fn upload_image_page(&mut self) {
        text_pass::upload_image_page(self)
    }

    #[cfg(test)]
    pub(crate) fn grow_glyph_atlas_for_test(&mut self) -> bool {
        self.text_runtime
            .glyph_atlas
            .grow_extent(crate::paint::atlas::AtlasKind::Glyph)
    }

    #[cfg(test)]
    pub(crate) fn force_glyph_atlas_extents_for_test(
        &mut self,
        mono_extent: u32,
        color_extent: u32,
        max_pages: u16,
    ) {
        self.text_runtime.glyph_atlas =
            crate::text::atlas::GlyphAtlasPages::with_extents(mono_extent, color_extent, max_pages);
    }

    #[cfg(test)]
    pub(crate) fn block_glyph_atlas_growth_for_test(&mut self) {
        self.text_runtime.glyph_atlas.block_growth();
    }

    #[cfg(test)]
    pub(crate) fn glyph_atlases_for_test(&self) -> crate::window::canvas_text::GlyphAtlases {
        crate::window::canvas_text::GlyphAtlases {
            mono_epoch: self.text_runtime.glyph_atlas.atlas_epoch(),
            color_epoch: self.text_runtime.glyph_atlas.color_atlas_epoch(),
        }
    }

    #[cfg(test)]
    pub(crate) fn color_glyph_page_pixels(&self) -> Option<((u32, u32), Vec<u8>)> {
        text_pass::color_glyph_page_pixels(self)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn glyph_page_pixels_all(&self) -> Vec<((u32, u32), Vec<u8>)> {
        text_pass::glyph_page_pixels_all(self)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn color_glyph_page_pixels_all(&self) -> Vec<((u32, u32), Vec<u8>)> {
        text_pass::color_glyph_page_pixels_all(self)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn resource_page_pixels_all(&self) -> Vec<((u32, u32), &[u8])> {
        text_pass::resource_page_pixels_all(self)
    }

    #[must_use]
    pub fn resources(&self) -> &ResourceCache {
        resources::resources(self)
    }

    #[must_use]
    pub fn image_diagnostics(&self) -> &[ImageDiagnostic] {
        &self.image_diagnostics
    }

    pub fn prepare_image_variant(
        &mut self,
        window: WindowId,
        image: ResourceImage,
        target: LogicalSize,
        fit: crate::node::image::ImageFit,
    ) -> Option<crate::paint::atlas::AtlasTile> {
        resources::prepare_image_variant(self, window, image, target, fit)
    }

    pub(crate) fn record_image_diagnostic(&mut self, diagnostic: ImageDiagnostic) {
        let resource = diagnostic.resource();
        if let Some(existing) = self
            .image_diagnostics
            .iter_mut()
            .find(|existing| existing.resource() == resource)
        {
            *existing = diagnostic;
            return;
        }
        self.image_diagnostics.push(diagnostic);
    }

    pub(crate) fn clear_image_diagnostic(&mut self, resource: ResourceId) {
        self.image_diagnostics
            .retain(|diagnostic| diagnostic.resource() != resource);
    }

    pub(crate) fn has_image_diagnostic(&self, resource: ResourceId) -> bool {
        self.image_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.resource() == resource)
    }

    pub fn insert_bitmap_for_window(
        &mut self,
        window: WindowId,
        bytes: &[u8],
    ) -> Result<ResourceImage, EngineError> {
        resources::insert_bitmap_for_window(self, window, bytes)
    }

    pub fn insert_svg_for_window(
        &mut self,
        window: WindowId,
        bytes: &[u8],
        intrinsic: LogicalSize,
    ) -> Result<ResourceImage, EngineError> {
        resources::insert_svg_for_window(self, window, bytes, intrinsic)
    }

    pub fn insert_bitmap_async_for_window(
        &mut self,
        window: WindowId,
        bytes: Bytes,
    ) -> Result<PendingResource, EngineError> {
        resources::insert_bitmap_async_for_window(self, window, bytes)
    }

    pub fn insert_svg_async_for_window(
        &mut self,
        window: WindowId,
        bytes: Bytes,
        intrinsic: LogicalSize,
    ) -> Result<PendingResource, EngineError> {
        resources::insert_svg_async_for_window(self, window, bytes, intrinsic)
    }

    #[must_use]
    pub fn geometry(&self) -> &crate::paint::geometry_store::GeometryStore {
        resources::geometry(self)
    }

    pub fn geometry_mut(&mut self) -> &mut crate::paint::geometry_store::GeometryStore {
        resources::geometry_mut(self)
    }

    pub fn set_geometry_transform(
        &mut self,
        window: WindowId,
        node: NodeId,
        transform: crate::math::Transform,
    ) -> Result<(), EngineError> {
        geometry::set_geometry_transform(self, window, node, transform)
    }

    pub fn update_geometry_vertices(
        &mut self,
        geometry: crate::paint::geometry::GeometryId,
        range: std::ops::Range<u32>,
        bytes: &[u8],
    ) -> Result<crate::paint::geometry::GeometryUpdate, EngineError> {
        geometry::update_vertices(self, geometry, range, bytes)
    }

    pub fn update_geometry_indices(
        &mut self,
        geometry: crate::paint::geometry::GeometryId,
        range: std::ops::Range<u32>,
        bytes: &[u8],
    ) -> Result<crate::paint::geometry::GeometryUpdate, EngineError> {
        geometry::update_indices(self, geometry, range, bytes)
    }

    pub fn truncate_geometry(
        &mut self,
        geometry: crate::paint::geometry::GeometryId,
        vertices: u32,
        indices: u32,
    ) -> Result<crate::paint::geometry::GeometryUpdate, EngineError> {
        geometry::truncate(self, geometry, vertices, indices)
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub(crate) fn signal_slot_counts_for_test(&self) -> (usize, usize, usize) {
        (
            self.store.slot_count_for_test(),
            self.store.live_slot_count_for_test(),
            self.store.free_slot_count_for_test(),
        )
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn dependency_graph(&self) -> &DependencyGraph {
        signal_api::dependency_graph(self)
    }

    #[cfg(test)]
    pub(crate) fn dependency_edge_count_for_test(&self) -> usize {
        signal_api::dependency_edge_count(self)
    }

    #[cfg(all(test, windows))]
    pub(crate) fn image_array_established_for_test(&self) -> Option<crate::render::AtlasArraySpec> {
        self.text_runtime.image_array_established
    }

    #[cfg(test)]
    pub(crate) fn set_next_window_id_for_test(&mut self, next: u32) {
        self.window_set.next_window_id = next;
    }

    #[must_use]
    pub fn runtime_handle(&self) -> &tokio::runtime::Handle {
        resources::runtime_handle(self)
    }

    pub fn signal<T: Clone + 'static>(&mut self, initial: T) -> Signal<T> {
        signal_api::signal(self, initial)
    }

    #[must_use]
    pub fn signal_scope(&mut self) -> SignalScope {
        signal_api::signal_scope(self)
    }

    pub fn signal_scoped<T: Clone + 'static>(
        &mut self,
        scope: SignalScope,
        initial: T,
    ) -> Signal<T> {
        signal_api::signal_scoped(self, scope, initial)
    }

    pub fn window_signal<T: Clone + 'static>(&mut self, window: WindowId, initial: T) -> Signal<T> {
        let scope = *self
            .window_set
            .scopes
            .get(&window)
            .expect("window signal scope: window does not exist");
        signal_api::signal_scoped(self, scope, initial)
    }

    pub fn release_scope(&mut self, scope: SignalScope) -> usize {
        let released = signal_api::release_scope(self, scope);
        animation::release_scope_completion_handlers(self, scope);
        released
    }

    pub fn transient<T: Clone + 'static>(&mut self, initial: T) -> Transient<T> {
        signal_api::transient(self, initial)
    }

    pub fn transient_scoped<T: Clone + 'static>(
        &mut self,
        scope: SignalScope,
        initial: T,
    ) -> Transient<T> {
        signal_api::transient_scoped(self, scope, initial)
    }

    pub fn write<T: Clone + PartialEq + 'static>(&mut self, signal: &Signal<T>, value: T) -> bool {
        signal_api::write(self, signal, value)
    }

    pub fn write_with<T: Clone + PartialEq + 'static>(
        &mut self,
        signal: &Signal<T>,
        body: impl FnOnce(&T) -> T,
    ) -> bool {
        signal_api::write_with(self, signal, body)
    }

    pub fn update<T: 'static>(&mut self, signal: &Signal<T>, update: impl FnOnce(&mut T)) -> bool {
        signal_api::update(self, signal, update)
    }

    pub fn update_with<T: 'static, R>(
        &mut self,
        signal: &Signal<T>,
        body: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        signal_api::update_with(self, signal, body)
    }

    pub fn write_transient<T: 'static>(&mut self, transient: &Transient<T>, value: T) {
        signal_api::write_transient(self, transient, value)
    }

    pub fn batch<R>(&mut self, body: impl FnOnce(&mut App) -> R) -> R {
        self.batch_depth += 1;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(self)));
        self.batch_depth = self.batch_depth.saturating_sub(1);
        if self.batch_depth == 0 && self.batch_wake {
            self.batch_wake = false;
            self.wake();
        }
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    #[must_use]
    pub fn batching(&self) -> bool {
        self.batch_depth > 0
    }

    #[must_use]
    pub fn frame_requests(&self) -> u64 {
        self.frame_requests
    }

    pub(crate) fn take_wake_request(&mut self) -> bool {
        frame::take_wake_request(self)
    }

    pub fn request_frame(&mut self, window: WindowId) -> Result<(), EngineError> {
        invalidate::request_frame(self, window)
    }

    pub fn request_repaint(
        &mut self,
        window: WindowId,
        damage: crate::math::LogicalRect,
    ) -> Result<(), EngineError> {
        invalidate::request_repaint(self, window, damage)
    }

    pub fn request_node_repaint(
        &mut self,
        window: WindowId,
        node: NodeId,
    ) -> Result<bool, EngineError> {
        invalidate::request_node_repaint(self, window, node)
    }

    pub fn clear_canvas_bind(&mut self, window: WindowId, node: NodeId) -> bool {
        let Some(target) = self.window_set.windows.get_mut(&window) else {
            return false;
        };
        target.tree_mut().clear_canvas_bind(node)
    }

    #[must_use]
    pub fn last_style_resolve(
        &self,
        window: WindowId,
    ) -> Option<crate::node::tree::style::StyleResolveStats> {
        inherit::last_style_resolve(self, window)
    }

    pub(crate) fn push_event(&mut self, window: WindowId, event: crate::event::Event) {
        self.note_frame_hook_trigger(FrameHookTrigger::AppDirty);
        self.input_state.events.push(window, event);
    }

    pub(crate) fn wake(&mut self) {
        if !self.frame_hook_active.is_empty() {
            self.note_frame_hook_trigger(FrameHookTrigger::AppDirty);
        }
        if self.batch_depth > 0 {
            self.batch_wake = true;
            return;
        }
        self.frame_requests = self.frame_requests.saturating_add(1);
        frame::request_frame(self)
    }

    pub fn set_action_handler(
        &mut self,
        window: WindowId,
        node: NodeId,
        action: Action,
        handler: impl FnMut(&mut ActionCtx<'_>) + 'static,
    ) -> Result<(), EngineError> {
        let target = self
            .window_set
            .windows
            .get_mut(&window)
            .ok_or(EngineError::UnknownWindow { window })?;
        if target
            .tree_mut()
            .set_action_handler(node, action, Box::new(handler))
        {
            Ok(())
        } else {
            Err(EngineError::StaleNode { node })
        }
    }

    pub fn set_window_action_handler(
        &mut self,
        window: WindowId,
        action: Action,
        handler: impl FnMut(&mut ActionCtx<'_>) + 'static,
    ) -> Result<(), EngineError> {
        let root = self
            .window(window)
            .ok_or(EngineError::UnknownWindow { window })?
            .tree()
            .root();
        self.set_action_handler(window, root, action, handler)
    }

    pub fn clear_action_handler(
        &mut self,
        window: WindowId,
        node: NodeId,
        action: &Action,
    ) -> bool {
        let Some(target) = self.window_set.windows.get_mut(&window) else {
            return false;
        };
        target.tree_mut().clear_action_handler(node, action)
    }

    pub fn clear_window_action_handler(&mut self, window: WindowId, action: &Action) -> bool {
        let Some(root) = self.window(window).map(|target| target.tree().root()) else {
            return false;
        };
        self.clear_action_handler(window, root, action)
    }

    #[cfg(any(target_os = "macos", test, feature = "test-support"))]
    fn has_registered_handler(&self, action: &Action) -> bool {
        self.window_set.windows.values().any(|window| {
            let tree = window.tree();
            let mut found = false;
            tree.for_each_dfs(|node| {
                found = found || tree.handles_action(node, action);
            });
            found
        })
    }

    pub fn bind_key(&mut self, binding: KeyBinding) {
        style_pass::bind_key(self, binding)
    }

    pub fn bind_key_scoped(
        &mut self,
        window: WindowId,
        scope: NodeId,
        binding: KeyBinding,
    ) -> Result<(), EngineError> {
        style_pass::bind_key_scoped(self, window, scope, binding)
    }

    pub fn unbind_key_scoped(
        &mut self,
        window: WindowId,
        scope: NodeId,
        key: KeyCode,
        modifiers: Modifiers,
    ) -> bool {
        style_pass::unbind_key_scoped(self, window, scope, key, modifiers)
    }

    pub fn unbind_scope_keys(&mut self, window: WindowId, scope: NodeId) -> usize {
        style_pass::unbind_scope_keys(self, window, scope)
    }

    pub fn unbind_key(&mut self, key: KeyCode, modifiers: Modifiers) -> bool {
        style_pass::unbind_key(self, key, modifiers)
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn edit_menu_availability(
        &self,
        text_editing: bool,
    ) -> crate::platform::menu::EditAvailability {
        crate::platform::menu::EditAvailability::resolve(text_editing, |key, modifiers| {
            self.input_state.bindings.iter().any(|binding| {
                binding.key == key
                    && binding.modifiers == modifiers
                    && (matches!(
                        binding.action,
                        Action::FocusNext | Action::FocusPrev | Action::Dismiss
                    ) || self.has_registered_handler(&binding.action))
            })
        })
    }

    #[must_use]
    pub fn read<T: 'static>(&self, signal: &Signal<T>) -> SignalRef<T> {
        signal_api::read(self, signal)
    }

    pub fn read_with<T: 'static, R>(&self, signal: &Signal<T>, body: impl FnOnce(&T) -> R) -> R {
        signal_api::read_with(self, signal, body)
    }

    pub fn set_input_thresholds(&mut self, thresholds: InputThresholds) {
        input::set_input_thresholds(self, thresholds)
    }

    #[must_use]
    pub fn read_transient<T: 'static>(&self, transient: &Transient<T>) -> SignalRef<T> {
        signal_api::read_transient(self, transient)
    }

    #[must_use]
    pub fn scroll_handle(&self, window: WindowId, node: NodeId) -> Option<ScrollHandle> {
        scroll::scroll_handle(self, window, node)
    }

    pub fn dispatch_action(
        &mut self,
        window: WindowId,
        node: NodeId,
        action: Action,
        source: ActionSource,
    ) -> bool {
        input::dispatch_action(self, window, node, action, source)
    }

    pub fn dispatch_action_focused(
        &mut self,
        window: WindowId,
        action: Action,
        source: ActionSource,
    ) -> bool {
        input::dispatch_action_focused(self, window, action, source)
    }

    pub(crate) fn dispatch_action_with_hit(
        &mut self,
        window: WindowId,
        node: NodeId,
        action: Action,
        source: ActionSource,
        hit: Option<HitResult>,
        modifiers: Modifiers,
    ) -> bool {
        input::dispatch_action_with_hit(self, window, node, action, source, hit, modifiers)
    }

    pub(crate) fn dispatch_action_from(
        &mut self,
        window: WindowId,
        start: NodeId,
        target: NodeId,
        action: Action,
        source: ActionSource,
        hit: Option<HitResult>,
        modifiers: Modifiers,
    ) -> bool {
        input::dispatch_action_from(self, window, start, target, action, source, hit, modifiers)
    }

    #[cfg(any(test, feature = "test-support", feature = "automation"))]
    pub(crate) fn dispatch_input(&mut self, window: WindowId, event: InputEvent) -> InputOutcome {
        self.note_frame_hook_trigger(FrameHookTrigger::Input);
        input::dispatch_input(self, window, event)
    }

    pub(crate) fn dispatch_input_tracked(
        &mut self,
        window: WindowId,
        event: InputEvent,
    ) -> (InputOutcome, bool) {
        self.note_frame_hook_trigger(FrameHookTrigger::Input);
        input::dispatch_input_tracked(self, window, event)
    }

    fn hit_at(&self, window: WindowId, position: LogicalPoint) -> Option<HitResult> {
        input::hit_at(self, window, position)
    }

    fn on_pointer_down(
        &mut self,
        window: WindowId,
        position: LogicalPoint,
        button: PointerButton,
        modifiers: Modifiers,
        timestamp: Instant,
        outcome: &mut InputOutcome,
    ) -> bool {
        input::on_pointer_down(
            self, window, position, button, modifiers, timestamp, outcome,
        )
    }

    fn on_pointer_move(
        &mut self,
        window: WindowId,
        position: LogicalPoint,
        modifiers: Modifiers,
        outcome: &mut InputOutcome,
    ) -> bool {
        input::on_pointer_move(self, window, position, modifiers, outcome)
    }

    fn on_pointer_up(
        &mut self,
        window: WindowId,
        position: LogicalPoint,
        button: PointerButton,
        modifiers: Modifiers,
        timestamp: Instant,
        outcome: &mut InputOutcome,
    ) -> bool {
        input::on_pointer_up(
            self, window, position, button, modifiers, timestamp, outcome,
        )
    }

    fn on_pointer_leave(&mut self, window: WindowId, modifiers: Modifiers) {
        input::on_pointer_leave(self, window, modifiers)
    }

    fn on_scroll(
        &mut self,
        window: WindowId,
        position: LogicalPoint,
        delta: LogicalPoint,
        unit: crate::event::ScrollUnit,
        phase: crate::event::ScrollPhase,
        modifiers: Modifiers,
        timestamp: Instant,
        outcome: &mut InputOutcome,
    ) {
        input::on_scroll(
            self, window, position, delta, unit, phase, modifiers, timestamp, outcome,
        )
    }

    fn on_key(
        &mut self,
        window: WindowId,
        code: KeyCode,
        state: KeyState,
        repeat: bool,
        modifiers: Modifiers,
        outcome: &mut InputOutcome,
    ) -> bool {
        input::on_key(self, window, code, state, repeat, modifiers, outcome)
    }

    fn click_count(
        &mut self,
        window: WindowId,
        node: NodeId,
        position: LogicalPoint,
        button: PointerButton,
        timestamp: Instant,
    ) -> u8 {
        input::click_count(self, window, node, position, button, timestamp)
    }

    fn apply_window_focus(&mut self, window: WindowId, focused: bool) {
        let was_active = self.window_set.windows.get(&window).map(Window::is_active);
        if !focused {
            input::on_window_focus_lost(self, window);
        }
        self.note_window_focus(window, focused);
        if was_active.is_some_and(|active| active != focused) {
            crate::focus::apply::note_window_active(self, window);
        }
    }

    fn cancel_pointer_session(&mut self, window: WindowId) {
        input::cancel_pointer_session(self, window)
    }

    #[must_use]
    pub fn focus(&self, window: WindowId) -> FocusState {
        focus::focus_state(self, window)
    }

    #[must_use]
    pub fn modal_scope(&self, window: WindowId) -> Option<NodeId> {
        focus::focus_scope(self, window)
    }

    #[must_use]
    pub fn hovered(&self, window: WindowId) -> Option<NodeId> {
        focus::hovered(self, window)
    }

    #[must_use]
    pub fn pointer_position(&self, window: WindowId) -> Option<LogicalPoint> {
        self.window(window).and_then(Window::pointer_position)
    }

    pub fn capture_pointer(&mut self, window: WindowId, node: NodeId) -> bool {
        input::capture_pointer(self, window, node)
    }

    pub fn release_pointer(&mut self, window: WindowId) -> bool {
        input::release_pointer(self, window)
    }

    #[must_use]
    pub fn pointer_captured(&self, window: WindowId) -> Option<NodeId> {
        input::pointer_captured(self, window)
    }

    #[must_use]
    pub fn key_down(&self, window: WindowId, code: KeyCode) -> bool {
        self.input_state
            .held_keys
            .get(&window)
            .is_some_and(|held| held.contains(&code))
    }

    pub fn set_focus(&mut self, window: WindowId, node: Option<NodeId>) -> bool {
        focus::set_focus(self, window, node)
    }

    pub fn set_active_descendant(&mut self, window: WindowId, node: Option<NodeId>) -> bool {
        focus::set_active_descendant(self, window, node)
    }

    pub fn focus_with(
        &mut self,
        window: WindowId,
        node: Option<NodeId>,
        opts: crate::focus::record::FocusOptions,
    ) -> bool {
        focus::focus_with(self, window, node, opts)
    }

    pub fn set_ime_cursor_area(
        &mut self,
        window: WindowId,
        node: NodeId,
        byte_index: usize,
    ) -> Result<(), EngineError> {
        focus::set_ime_cursor_area(self, window, node, byte_index)
    }

    pub fn clear_ime_cursor_area(&mut self, window: WindowId) {
        focus::clear_ime_cursor_area(self, window)
    }

    pub fn set_ime_enabled(&mut self, window: WindowId, enabled: bool) {
        let changed = focus::set_ime_enabled(self, window, enabled);
        if !enabled {
            crate::text_edit::clear_managed_ime_cursor_area(self, window);
        } else if changed {
            self.wake();
        }
    }

    pub fn ime_cursor_area(&self, window: WindowId) -> Result<Option<LogicalRect>, EngineError> {
        focus::ime_cursor_area(self, window)
    }

    pub fn focus_next(&mut self, window: WindowId) -> Option<NodeId> {
        focus::focus_next(self, window)
    }

    pub fn focus_prev(&mut self, window: WindowId) -> Option<NodeId> {
        focus::focus_prev(self, window)
    }

    pub fn make_scroll(
        &mut self,
        window: WindowId,
        node: NodeId,
        config: ScrollConfig,
    ) -> Result<ScrollHandle, EngineError> {
        scroll::make_scroll(self, window, node, config)
    }

    pub fn set_scroll_proxy(
        &mut self,
        window: WindowId,
        node: NodeId,
        target: Option<NodeId>,
    ) -> Result<(), EngineError> {
        scroll::set_scroll_proxy(self, window, node, target)
    }

    pub fn set_scroll_thumb(
        &mut self,
        window: WindowId,
        container: NodeId,
        thumb: Option<NodeId>,
    ) -> Result<(), EngineError> {
        scroll::set_scroll_thumb(self, window, container, thumb)
    }

    pub fn set_scroll_content(
        &mut self,
        handle: &ScrollHandle,
        content: LogicalSize,
    ) -> Result<(), EngineError> {
        scroll::set_scroll_content(self, handle, content)
    }

    pub fn set_scroll_line_height(
        &mut self,
        handle: &ScrollHandle,
        line_height: LogicalPx,
    ) -> Result<(), EngineError> {
        scroll::set_scroll_line_height(self, handle, line_height)
    }

    pub fn scroll_to(
        &mut self,
        handle: &ScrollHandle,
        offset: LogicalPoint,
    ) -> Result<(), EngineError> {
        scroll::scroll_to(self, handle, offset)
    }

    #[must_use]
    pub fn scroll_visual_offset(&self, handle: &ScrollHandle) -> Option<LogicalPoint> {
        scroll::scroll_state(self, handle).map(|state| state.offset)
    }

    fn normalize_scroll_offsets(&mut self, window: WindowId) {
        scroll::normalize_scroll_offsets(self, window)
    }

    pub(crate) fn clamp_scroll_offsets(&mut self, window: WindowId) -> bool {
        scroll::clamp_scroll_offsets(self, window)
    }

    pub fn scroll_by(
        &mut self,
        handle: &ScrollHandle,
        delta: LogicalPoint,
    ) -> Result<(), EngineError> {
        scroll::scroll_by(self, handle, delta)
    }

    #[must_use]
    pub fn scroll_state(&self, handle: &ScrollHandle) -> Option<ScrollState> {
        scroll::scroll_state(self, handle)
    }

    pub fn clear_scroll(&mut self, handle: &ScrollHandle) -> Result<(), EngineError> {
        scroll::clear_scroll(self, handle)
    }

    pub fn make_virtual_list(
        &mut self,
        window: WindowId,
        container: NodeId,
        config: VirtualListConfig,
    ) -> Result<VirtualList, EngineError> {
        virtual_list::make_virtual_list(self, window, container, config)
    }

    pub fn set_virtual_items(
        &mut self,
        list: &VirtualList,
        count: usize,
        build: impl FnMut(usize) -> NodeBuilder + 'static,
    ) -> Result<(), EngineError> {
        virtual_list::set_virtual_items(self, list, count, build)
    }

    pub fn set_virtual_items_keyed(
        &mut self,
        list: &VirtualList,
        count: usize,
        key: impl Fn(usize) -> u64,
        build: impl FnMut(usize) -> NodeBuilder + 'static,
    ) -> Result<(), EngineError> {
        virtual_list::set_virtual_items_keyed(self, list, count, key, build)
    }

    #[must_use]
    pub fn virtual_list_state(&self, list: &VirtualList) -> Option<VirtualListState> {
        virtual_list::virtual_list_state(self, list)
    }

    #[must_use]
    pub fn virtual_row_index(&self, list: &VirtualList, row: NodeId) -> Option<usize> {
        virtual_list::virtual_row_index(self, list, row)
    }

    pub fn set_virtual_extents(
        &mut self,
        list: &VirtualList,
        extents: &[LogicalPx],
    ) -> Result<(), EngineError> {
        virtual_list::set_virtual_extents(self, list, extents)
    }

    pub fn scroll_to_item(
        &mut self,
        list: &VirtualList,
        index: usize,
        align: ItemAlign,
    ) -> Result<(), EngineError> {
        virtual_list::scroll_to_item(self, list, index, align)
    }

    pub(crate) fn rewindow_virtuals(&mut self, window: WindowId) {
        virtual_list::rewindow_virtuals(self, window)
    }

    fn rewindow_virtual(&mut self, window: WindowId, node: NodeId) {
        virtual_list::rewindow_virtual(self, window, node)
    }

    pub fn open_popup(
        &mut self,
        window: WindowId,
        spec: PopupSpec,
        content: impl FnOnce(&mut App, WindowId, NodeId) -> Result<(), EngineError>,
        on_dismiss: Option<Box<dyn Fn(&mut App, PopupDismiss) -> DismissOutcome>>,
    ) -> Result<PopupId, PopupError> {
        popup::open_popup(self, window, spec, content, on_dismiss)
    }

    pub fn close_popup(&mut self, id: PopupId) -> Result<(), PopupError> {
        popup::close_popup(self, id)
    }

    pub fn close_popup_chain(&mut self, id: PopupId) -> Result<(), PopupError> {
        popup::close_popup_chain(self, id)
    }

    pub fn begin_close_popup(
        &mut self,
        id: PopupId,
        reason: DismissReason,
    ) -> Result<bool, PopupError> {
        popup::begin_close_popup(self, id, reason)
    }

    #[must_use]
    pub fn popup_state(&self, id: PopupId) -> Option<PopupState> {
        popup::popup_state(self, id)
    }

    pub fn set_popup_a11y(&mut self, id: PopupId, a11y: PopupA11y) -> Result<bool, PopupError> {
        popup::set_popup_a11y(self, id, a11y)
    }

    pub fn set_popup_initial_focus(
        &mut self,
        id: PopupId,
        node: NodeId,
    ) -> Result<bool, PopupError> {
        popup::set_popup_initial_focus(self, id, node)
    }

    pub fn raise_popup(&mut self, id: PopupId) -> Result<(), PopupError> {
        popup::raise_popup(self, id)
    }

    pub fn set_popup_anchor(&mut self, id: PopupId, anchor: Anchor) -> Result<(), PopupError> {
        popup::set_popup_anchor(self, id, anchor)
    }

    pub fn request_popup_measure(&mut self, id: PopupId) -> Result<(), PopupError> {
        popup::request_popup_measure(self, id)
    }

    #[must_use]
    pub fn popup_rect(&self, id: PopupId) -> Option<PopupRect> {
        popup::popup_rect(self, id)
    }

    #[must_use]
    pub fn popup_anchor_rect(&self, id: PopupId) -> Option<LogicalRect> {
        popup::popup_anchor_rect(self, id)
    }

    #[must_use]
    pub fn popup_anchor_visible(&self, id: PopupId) -> Option<bool> {
        popup::popup_anchor_visible(self, id)
    }

    #[must_use]
    pub fn window_scroll_epoch(&self, window: WindowId) -> Option<u64> {
        self.window(window).map(Window::scroll_epoch)
    }

    #[must_use]
    pub fn popup_stack(&self, window: WindowId) -> Option<PopupStackSnapshot> {
        popup::popup_stack(self, window)
    }

    #[must_use]
    pub fn popup_pointer(&self, window: WindowId) -> Option<LogicalPoint> {
        popup::popup_pointer(self, window)
    }

    pub fn dismiss_topmost(&mut self, window: WindowId, reason: DismissReason) -> bool {
        popup::dismiss_topmost(self, window, reason)
    }

    #[must_use]
    pub fn popup_diagnostics(&self, window: WindowId) -> Vec<crate::popup::PopupDiagnostic> {
        self.window(window)
            .map_or_else(Vec::new, |target| target.popups().diagnostics().to_vec())
    }

    pub fn window_focus_lost(&mut self, window: WindowId) {
        self.note_frame_hook_trigger(FrameHookTrigger::Input);
        self.apply_window_focus(window, false);
    }

    pub fn window_focus_gained(&mut self, window: WindowId) {
        self.note_frame_hook_trigger(FrameHookTrigger::Input);
        self.apply_window_focus(window, true);
    }

    pub fn remove_node(
        &mut self,
        window: WindowId,
        node: NodeId,
    ) -> Result<RemoveOutcome, EngineError> {
        window_set::remove_node(self, window, node)
    }

    #[must_use = "scope 错配会不可恢复地释放其它组件的值（引擎只能拒绝可证明的错配），必须检查返回的 RemoveOutcome"]
    pub fn remove_node_with_scope(
        &mut self,
        window: WindowId,
        node: NodeId,
        scope: SignalScope,
    ) -> Result<RemoveOutcome, EngineError> {
        window_set::remove_node_with_scope(self, window, node, scope)
    }

    #[must_use]
    pub fn drag_state(&self, window: WindowId) -> Option<DragState> {
        input::drag_state(self, window)
    }

    #[must_use]
    pub fn drag(&self, state: &DragState) -> Option<DragInfo> {
        input::drag(self, state)
    }

    pub fn cancel_drag(&mut self, state: &DragState) -> bool {
        input::cancel_drag(self, state)
    }

    pub fn set_reduce_motion(&mut self, reduce_motion: bool) {
        self.animation_state.reduce_motion = reduce_motion;
        let Some(signal) = self.animation_state.reduce_motion_source else {
            return;
        };
        let _ = self.write(&signal, reduce_motion);
    }

    pub fn bind_reduce_motion(&mut self, signal: Signal<bool>) {
        self.animation_state.reduce_motion = *self.read(&signal);
        self.animation_state.reduce_motion_source = Some(signal);
    }

    #[must_use]
    pub fn reduce_motion(&self) -> bool {
        match self.animation_state.reduce_motion_source {
            Some(signal) => *self.read(&signal),
            None => self.animation_state.reduce_motion,
        }
    }

    pub fn animate(
        &mut self,
        window: WindowId,
        node: NodeId,
        target: AnimationTarget,
        spec: AnimationSpec,
    ) -> Result<AnimationId, EngineError> {
        animation::animate_node(self, None, window, node, target, spec, false, None)
    }

    pub fn animate_with_handle(
        &mut self,
        window: WindowId,
        node: NodeId,
        target: AnimationTarget,
        spec: AnimationSpec,
    ) -> Result<(AnimationId, AnimationHandle), EngineError> {
        let handle = AnimationHandle::new(0.0);
        let id = animation::animate_node(
            self,
            None,
            window,
            node,
            target,
            spec,
            false,
            Some(handle.clone()),
        )?;
        Ok((id, handle))
    }

    pub fn animate_scoped(
        &mut self,
        owner: SignalScope,
        window: WindowId,
        node: NodeId,
        target: AnimationTarget,
        spec: AnimationSpec,
    ) -> Result<AnimationId, EngineError> {
        animation::animate_node(self, Some(owner), window, node, target, spec, false, None)
    }

    pub fn animate_scoped_with_handle(
        &mut self,
        owner: SignalScope,
        window: WindowId,
        node: NodeId,
        target: AnimationTarget,
        spec: AnimationSpec,
    ) -> Result<(AnimationId, AnimationHandle), EngineError> {
        let handle = AnimationHandle::new(0.0);
        let id = animation::animate_node(
            self,
            Some(owner),
            window,
            node,
            target,
            spec,
            false,
            Some(handle.clone()),
        )?;
        Ok((id, handle))
    }

    pub fn animate_layout(
        &mut self,
        window: WindowId,
        node: NodeId,
        target: AnimationTarget,
        spec: AnimationSpec,
    ) -> Result<AnimationId, EngineError> {
        animation::animate_node(self, None, window, node, target, spec, true, None)
    }

    pub fn animate_layout_with_handle(
        &mut self,
        window: WindowId,
        node: NodeId,
        target: AnimationTarget,
        spec: AnimationSpec,
    ) -> Result<(AnimationId, AnimationHandle), EngineError> {
        let handle = AnimationHandle::new(0.0);
        let id = animation::animate_node(
            self,
            None,
            window,
            node,
            target,
            spec,
            true,
            Some(handle.clone()),
        )?;
        Ok((id, handle))
    }

    pub fn animate_progress(
        &mut self,
        window: WindowId,
        nodes: &[NodeId],
        spec: AnimationSpec,
    ) -> Result<(AnimationId, AnimationHandle), EngineError> {
        let handle = AnimationHandle::new(0.0);
        let id = animation::animate_progress(self, None, window, nodes, spec, handle.clone())?;
        Ok((id, handle))
    }

    pub fn animate_progress_scoped(
        &mut self,
        owner: SignalScope,
        window: WindowId,
        nodes: &[NodeId],
        spec: AnimationSpec,
    ) -> Result<(AnimationId, AnimationHandle), EngineError> {
        let handle = AnimationHandle::new(0.0);
        let id =
            animation::animate_progress(self, Some(owner), window, nodes, spec, handle.clone())?;
        Ok((id, handle))
    }

    pub fn on_animation_complete(
        &mut self,
        handler: impl FnMut(&mut App, AnimationCompletion) + 'static,
    ) {
        self.animation_state.complete_handler = Some(Box::new(handler));
    }

    pub fn on_animation_complete_scoped(
        &mut self,
        scope: SignalScope,
        handler: impl FnMut(&mut App, AnimationCompletion) + 'static,
    ) {
        let handlers = &mut self.animation_state.scoped_complete_handlers;
        match handlers
            .iter_mut()
            .find(|(registered, _)| *registered == scope)
        {
            Some((_, existing)) => *existing = Box::new(handler),
            None => handlers.push((scope, Box::new(handler))),
        }
    }

    pub fn after(
        &mut self,
        window: WindowId,
        delay: Duration,
        callback: impl FnOnce(&mut App) + 'static,
    ) -> Result<TimerId, EngineError> {
        timer::after(self, window, None, delay, callback)
    }

    pub fn after_scoped(
        &mut self,
        window: WindowId,
        scope: NodeId,
        delay: Duration,
        callback: impl FnOnce(&mut App) + 'static,
    ) -> Result<TimerId, EngineError> {
        timer::after(self, window, Some(scope), delay, callback)
    }

    pub fn cancel_timer(&mut self, id: &TimerId) -> bool {
        timer::cancel(self, id)
    }

    pub(crate) fn timer_live(&self, id: &TimerId) -> bool {
        timer::is_live(self, id)
    }

    #[must_use]
    pub(crate) fn caret_blink(&self) -> &crate::text_edit::CaretBlink {
        &self.animation_state.caret_blink
    }

    pub(crate) fn caret_blink_mut(&mut self) -> &mut crate::text_edit::CaretBlink {
        &mut self.animation_state.caret_blink
    }

    #[must_use]
    pub(crate) fn now(&self) -> Instant {
        if self.clock_live {
            Instant::now()
        } else {
            self.clock
        }
    }

    #[must_use]
    pub fn next_wake_deadline(&self) -> Option<Instant> {
        let timer = timer::next_deadline(self);
        let completion = animation::completion_deadline(self);
        match (timer, completion) {
            (Some(timer), Some(completion)) => Some(timer.min(completion)),
            (timer, completion) => timer.or(completion),
        }
    }

    pub(crate) fn tick_animation_deadlines(&mut self) {
        animation::deadline_tick(self, self.clock);
    }

    #[cfg(all(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn timer_count_for_test(&self) -> usize {
        timer::count(self)
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn take_pump_wake_for_test(&self) -> bool {
        self.dispatcher.take_frame_wake()
    }

    #[cfg(all(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn pending_animation_completions_for_test(&self) -> usize {
        self.animation_state.completions.len()
    }

    pub fn cancel_animation(&mut self, id: &AnimationId) -> bool {
        animation::cancel_animation(self, id)
    }

    #[must_use]
    pub fn animations_running(&self, window: WindowId) -> bool {
        animation::animations_running(self, window)
    }

    #[must_use]
    pub(crate) fn window_needs_service(&self, window: WindowId) -> bool {
        animation::needs_service(self, window)
    }

    #[cfg(all(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn palette_handoff_active(&self, window: WindowId) -> bool {
        self.animation_state
            .animations
            .iter()
            .any(|slot| slot.window == window && slot.handoff.is_some())
    }

    #[cfg(all(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn color_handoff_boundary_counts(&self) -> ColorHandoffBoundaryCounts {
        self.animation_state.color_boundaries
    }

    #[cfg(test)]
    pub(crate) fn has_animations(&self) -> bool {
        animation::has_animations(self)
    }

    #[cfg(test)]
    pub(crate) fn needs_continuous_frames(&self) -> bool {
        animation::needs_continuous_frames(self)
    }

    fn tick_animations(&mut self, window: WindowId) {
        let frame_time = self.frame_time;
        animation::tick_animations(self, window, frame_time)
    }

    pub(crate) fn sync_clock(&mut self) {
        self.clock = Instant::now();
        self.frame_time = self.clock;
    }

    pub(crate) fn sync_clock_live(&mut self) {
        self.clock = Instant::now();
        self.frame_time = self.clock;
        self.clock_live = true;
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn use_engine_clock(&mut self) {
        self.clock_live = false;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn advance_clock(&mut self, by: Duration) {
        self.clock += by;
        self.frame_time = self.clock;
    }

    pub(crate) fn take_cursor_change(&mut self) -> Option<(WindowId, Cursor)> {
        input::take_cursor_change(self)
    }

    pub(crate) fn take_capture_requests(&mut self) -> Vec<(WindowId, bool)> {
        input::take_capture_requests(self)
    }

    #[must_use]
    pub fn frame_time(&self) -> Instant {
        self.frame_time
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn clock(&self) -> Instant {
        self.clock
    }

    #[must_use]
    pub fn ime_enabled(&self, window: WindowId) -> bool {
        focus::ime_enabled(self, window)
    }

    pub fn create_window(&mut self, options: WindowOptions) -> WindowId {
        match window_set::try_create_window(self, options) {
            Ok(id) => id,
            Err(error) => panic!("{error}"),
        }
    }

    pub fn try_create_window(&mut self, options: WindowOptions) -> Result<WindowId, EngineError> {
        window_set::try_create_window(self, options)
    }

    pub fn set_max_windows_per_tick(&mut self, max: u32) {
        self.window_set.schedule.set_max_windows_per_tick(max);
    }

    #[must_use]
    pub fn max_windows_per_tick(&self) -> u32 {
        self.window_set.schedule.max_windows_per_tick()
    }

    #[must_use]
    pub fn window_schedule_report(&self) -> crate::window::resources::WindowScheduleReport {
        self.window_set.schedule.report()
    }

    pub fn set_window_gpu_budget(&mut self, bytes: u64) {
        self.window_set.gpu_budget_bytes = bytes.max(1);
    }

    #[must_use]
    pub fn window_gpu_budget(&self) -> u64 {
        self.window_set.gpu_budget_bytes
    }

    #[must_use]
    pub fn window_gpu_budget_report(&self) -> crate::window::resources::WindowGpuBudgetReport {
        window_set::window_gpu_budget_report(self)
    }

    pub fn frame_tick(&mut self) -> Result<crate::window::resources::FrameTickReport, EngineError> {
        window_set::frame_tick(self)
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
    pub(crate) fn begin_frame_tick(
        &mut self,
    ) -> Result<crate::window::resources::FrameTickReport, EngineError> {
        window_set::begin_frame_tick(self)
    }

    pub fn poll_window_resources(&mut self) {
        let mut ready: Vec<crate::window::WindowId> = Vec::new();
        for (id, window) in self.window_set.windows.iter_mut() {
            if window.poll_window_resources() {
                ready.push(*id);
            }
        }
        for id in ready {
            let _ = invalidate::request_full_repaint(self, id);
        }
    }

    pub(crate) fn note_window_schedule_tick(&mut self, built: u32, deferred: u32, pending: u32) {
        self.window_set.schedule.note_tick(built, deferred, pending);
    }

    #[must_use]
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        window_set::window(self, id)
    }

    #[must_use]
    pub fn last_frame_presentation(&self, window: WindowId) -> Option<FramePresentation> {
        self.window(window)
            .and_then(Window::last_frame_presentation)
    }

    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        window_set::window_mut(self, id)
    }

    pub fn set_drag_regions(&mut self, window: WindowId, regions: &[LogicalRect]) {
        window_set::set_drag_regions(self, window, regions)
    }

    pub fn set_maximize_hit_region(&mut self, window: WindowId, region: Option<LogicalRect>) {
        window_set::set_maximize_hit_region(self, window, region)
    }

    pub fn on_close(&mut self, id: WindowId, handler: impl FnMut(&mut Self) -> bool + 'static) {
        window_set::on_close(self, id, handler)
    }

    pub(crate) fn request_close(&mut self, id: WindowId) -> bool {
        window_set::request_close(self, id)
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn request_close_all(&mut self, ids: &[WindowId]) -> bool {
        window_set::request_close_all(self, ids)
    }

    pub fn close_window(&mut self, id: WindowId) -> bool {
        window_set::close_window(self, id)
    }

    pub fn request_window_control(
        &mut self,
        window: WindowId,
        control: crate::window::WindowControl,
    ) -> Result<(), EngineError> {
        window_set::request_window_control(self, window, control)
    }

    pub(crate) fn take_window_control(
        &mut self,
    ) -> Option<(WindowId, crate::window::WindowControl)> {
        window_set::take_window_control(self)
    }

    pub fn set_title(
        &mut self,
        window: WindowId,
        title: smol_str::SmolStr,
    ) -> Result<(), EngineError> {
        window_set::set_title(self, window, title)
    }

    pub fn set_traffic_light_position(
        &mut self,
        window: WindowId,
        inset: crate::math::LogicalPoint,
    ) -> Result<(), EngineError> {
        window_set::set_traffic_light_position(self, window, inset)
    }

    #[must_use]
    pub fn traffic_light_inset(&self, window: WindowId) -> Option<crate::math::LogicalPoint> {
        window_set::traffic_light_inset(self, window)
    }

    pub fn windows(&self) -> impl Iterator<Item = (WindowId, &Window)> {
        window_set::windows(self)
    }

    #[cfg(feature = "hud")]
    fn prepare_debug_hud(&mut self, window: WindowId) {
        debug::prepare_debug_hud(self, window)
    }

    #[cfg(feature = "hud")]
    fn apply_debug_hud(&mut self, window: WindowId) {
        debug::apply_debug_hud(self, window)
    }

    pub fn refresh_styles(&mut self, window: WindowId) -> Option<StylePassReport> {
        let report = style_pass::refresh_styles(self, window);
        if report.is_some_and(|report| report.follow_up) {
            self.note_frame_hook_trigger(FrameHookTrigger::AppDirty);
            self.wake();
        }
        report
    }

    pub fn on_a11y_action(
        &mut self,
        action: crate::a11y::A11yAction,
        handler: impl FnMut(&mut crate::a11y::A11yActionCtx<'_>) + 'static,
    ) -> bool {
        a11y::on_a11y_action(self, action, handler)
    }

    pub fn off_a11y_action(&mut self, action: crate::a11y::A11yAction) -> bool {
        a11y::off_a11y_action(self, action)
    }

    pub fn set_a11y_patch(
        &mut self,
        window: WindowId,
        node: NodeId,
        patch: crate::a11y::A11yPatch,
    ) -> Result<(), EngineError> {
        a11y::set_a11y_patch(self, window, node, patch)
    }

    #[must_use]
    pub fn a11y_diagnostics(&self) -> &[crate::a11y::A11yDiagnostic] {
        a11y::a11y_diagnostics(self)
    }

    pub(crate) fn a11y_note(&mut self, diagnostic: crate::a11y::A11yDiagnostic) {
        a11y::a11y_note(self, diagnostic)
    }

    pub(crate) fn a11y_has_handler(&self, action: crate::a11y::A11yAction) -> bool {
        a11y::a11y_has_handler(self, action)
    }

    pub(crate) fn a11y_take_handler(
        &mut self,
        action: crate::a11y::A11yAction,
    ) -> Option<Box<dyn FnMut(&mut crate::a11y::A11yActionCtx<'_>)>> {
        a11y::a11y_take_handler(self, action)
    }

    pub(crate) fn a11y_put_handler(
        &mut self,
        action: crate::a11y::A11yAction,
        handler: Box<dyn FnMut(&mut crate::a11y::A11yActionCtx<'_>)>,
    ) {
        a11y::a11y_put_handler(self, action, handler)
    }

    #[must_use]
    pub(crate) fn a11y_pending(&self, window: WindowId) -> bool {
        a11y::a11y_pending(self, window)
    }

    #[must_use]
    pub(crate) fn window_a11y_epoch(
        &self,
        window: WindowId,
    ) -> Option<crate::a11y::adapter::A11yConsumerEpoch> {
        a11y::window_a11y_epoch(self, window)
    }

    pub(crate) fn a11y_retry_pending(&self) -> bool {
        a11y::a11y_retry_pending(self)
    }

    #[must_use]
    pub(crate) fn a11y_backlog_pending(&self) -> bool {
        a11y::a11y_backlog_pending(self)
    }

    pub(crate) fn wake_for_a11y_backlog(
        &mut self,
        dispatcher: &crate::platform::dispatcher::Dispatcher,
    ) {
        a11y::wake_for_a11y_backlog(self, dispatcher)
    }
    pub(crate) fn a11y_take(&mut self, window: WindowId) -> Option<crate::a11y::A11yTreeSnapshot> {
        a11y::a11y_take(self, window)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn set_a11y_capture(&mut self, window: WindowId, on: bool) {
        a11y::set_a11y_capture(self, window, on)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn attach_a11y(
        &mut self,
        window: WindowId,
        snapshot: crate::a11y::A11yTreeSnapshot,
    ) {
        a11y::attach_a11y(self, window, snapshot)
    }

    pub(crate) fn poll_renderers(&mut self) -> Result<(), EngineError> {
        resources::poll_renderers(self)
    }

    pub fn frame(&mut self, window: WindowId) -> Option<Result<FrameOutcome, EngineError>> {
        frame::frame(self, window, None)
    }

    #[must_use]
    pub fn frame_refresh_hz(&self, window: WindowId) -> Option<f32> {
        self.window(window).and_then(Window::frame_refresh_hz)
    }

    fn abort_frame(&mut self, window: WindowId, ticket: FrameTicket) {
        frame::abort_frame(self, window, ticket)
    }

    fn record_idle(&mut self, window: WindowId) {
        frame::record_idle(self, window)
    }

    pub(crate) fn resolve_canvas_text(
        &mut self,
        window: WindowId,
    ) -> Option<Result<canvas_text::CanvasTextReport, EngineError>> {
        canvas_text::resolve_canvas_text(self, window)
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn shape_count_for_test(&self) -> u32 {
        self.text_runtime.text.shape_count()
    }

    #[cfg(test)]
    pub(crate) fn consumed_key_window_count_for_test(&self) -> usize {
        self.input_state.consumed_keys.len()
    }

    #[must_use]
    pub(crate) fn focused_window(&self) -> Option<WindowId> {
        self.window_set.focused
    }

    pub(crate) fn note_window_focus(&mut self, window: WindowId, focused: bool) {
        if let Some(target) = self.window_set.windows.get_mut(&window) {
            target.note_active(focused);
        }
        if focused {
            self.window_set.focused = Some(window);
        } else if self.window_set.focused == Some(window) {
            self.window_set.focused = None;
        }
        crate::text_edit::sync_window_focus(self, window, focused);
    }

    fn repaint_text_if_atlas_changed(&mut self) {
        text_pass::repaint_text_if_atlas_changed(self);
    }

    fn invalidate_all_text(&mut self) {
        text_pass::invalidate_all_text(self)
    }

    #[cfg(test)]
    pub(crate) fn set_hinting_override_for_test(&mut self, hinting: Option<bool>) {
        self.text_runtime
            .raster
            .set_hinting_override_for_test(hinting);
    }

    fn invalidate(&mut self, signal: SignalId) {
        style_pass::invalidate(self, signal)
    }

    probe::probe_methods!();

    text_edit_api::text_methods!();

    #[cfg(feature = "hud")]
    debug::hud_methods!();

    #[cfg(feature = "automation")]
    automation::automation_methods!();
}

#[cfg(test)]
mod boundary_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod multi_window_tests;

#[cfg(test)]
mod text_edit_tests;

#[cfg(all(test, feature = "test-support"))]
mod text_edit_pointer_tests;

#[cfg(all(test, feature = "test-support"))]
mod text_edit_p3_tests;

#[cfg(test)]
mod focus_tests;
#[cfg(test)]
mod interaction_tests;

#[cfg(test)]
mod resources_tests;

#[cfg(test)]
mod invalidate_tests;

#[cfg(all(test, feature = "test-support"))]
mod image_tests;
#[cfg(test)]
mod scoped_tests;

#[cfg(all(test, feature = "perf-probe"))]
mod input_latency_tests;

#[cfg(all(test, feature = "test-support"))]
mod e10_tests;

#[cfg(all(test, feature = "test-support"))]
mod e17_tests;

#[cfg(all(test, feature = "test-support"))]
mod removal_tests;

#[cfg(all(test, feature = "automation"))]
mod automation_tests;
